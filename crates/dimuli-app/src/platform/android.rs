//! Android platform: JNI bridge to the Kotlin activity.
// The only module allowed to use `unsafe` (docs/CODING_GUIDELINES.md §3): JNI needs it.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::CString;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Once, OnceLock};
use std::time::Instant;

use collage_core::EXIF_HEAD_BYTES;
use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteArray, JLongArray, JObject, JObjectArray, JString};
use jni::refs::Global;
use jni::{Env, JValue, JavaVM, jni_sig, jni_str, native_method};
use slint::android::AndroidApp;

use super::large_event::{large_image_event, large_size_is_valid};
use super::native_events::{
    access_facts, analyse_input_is_valid, analysis_words, batch_shape_is_valid, color_words,
    front_camera_code, gallery_batch_event, gallery_progress_event, images_picked_event,
    pick_failed_event, read_limited, recognise_words, saved_event, shared_event,
};
use super::{
    AccessFacts, KnownPhoto, MAX_THUMBNAIL_REQUEST, Platform, PlatformEvent, ScanWindow, post_event,
};
use crate::place_packages::{Control, FetchError, parse_frame};
use crate::recognition::{Analysis, RECOGNITION_VERSION, Recognizer};
use crate::texts;

/// Local reference capacity per JNI call; `forget_images` makes one string per image (`MAX_IMAGES`) plus
/// the array and an empty filler string, so this leaves generous headroom.
const LOCAL_FRAME_CAPACITY: usize = 64;
/// Largest model file read from the APK assets.
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

/// The face recogniser shared by the Kotlin scan workers; `None` if it could not be loaded.
/// Every path of [`AndroidPlatform::load_models`] sets it, so waiting workers cannot hang.
static RECOGNIZER: OnceLock<Option<Arc<Recognizer>>> = OnceLock::new();

thread_local! {
    /// The control of the download this thread is running, for [`native_place_progress`].
    static TRANSFER: RefCell<Option<Arc<Control>>> = const { RefCell::new(None) };
}

/// Holds [`TRANSFER`] for the duration of one Kotlin call, however it ends.
struct CurrentTransfer;

impl CurrentTransfer {
    fn enter(control: Arc<Control>) -> Self {
        TRANSFER.with(|current| current.replace(Some(control)));
        Self
    }
}

impl Drop for CurrentTransfer {
    fn drop(&mut self) {
        TRANSFER.with(|current| current.replace(None));
    }
}

/// Called by android-activity on its own `android_main` thread (may run more than once per process).
///
/// Fails safe: if Slint cannot start or the Kotlin bridge cannot be registered (for example because
/// R8 removed a native method), the error is logged and the Activity is finished instead of
/// showing a UI whose buttons never get a result. `with_activity` attaches through
/// `attach_current_thread`, which catches a pending Java exception on exit, so the closing JNI call
/// is legal after a failed call.
#[unsafe(no_mangle)] // SAFETY: unique symbol looked up by android-activity's NativeActivity glue.
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("dimuli")
            .with_max_level(log::LevelFilter::Info),
    );
    log::info!("dimuli started, version {}", crate::build_info::version());
    let mut platform = AndroidPlatform {
        app: app.clone(),
        collage_lost: false,
    };
    if let Err(error) = slint::android::init(app) {
        log::error!("cannot init slint: {error}");
        platform.close_app();
        return;
    }
    if let Err(error) = platform.register_natives() {
        log::error!("cannot register native methods: {error}");
        platform.close_app();
        return;
    }
    platform.load_models();
    platform.collage_lost = match platform.with_activity(|env, activity| {
        env.call_method(
            activity,
            jni_str!("collageLostOnRestart"),
            jni_sig!(() -> jboolean),
            &[],
        )?
        .z()
    }) {
        Ok(value) => value,
        Err(error) => {
            log::error!("cannot read restart status: {error}");
            false
        }
    };
    log::info!("collage lost on restart: {}", platform.collage_lost);
    // Strictly after `slint::android::init`: Slint registers its own back callback on API >= 34
    // and the last registered callback wins.
    platform.call_void(jni_str!("installBackCallback"));
    let platform = Rc::new(platform);
    if let Err(error) = crate::run(platform.clone()) {
        log::error!("UI failed: {error}");
        platform.close_app();
    }
}

/// Platform services on Android. Holds the `AndroidApp` itself, never in a static: `android_main`
/// can run again in the same process after `finish()`.
pub(crate) struct AndroidPlatform {
    app: AndroidApp,
    collage_lost: bool,
}

impl AndroidPlatform {
    fn with_activity<R>(
        &self,
        f: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> jni::errors::Result<R>,
    ) -> jni::errors::Result<R> {
        let vm = JavaVM::singleton()?;
        let raw = self.app.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            // SAFETY: `raw` is android-activity's unowned global ref to the Activity; it stays valid
            // while `self.app` lives, and the borrowing cast never deletes it.
            let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
            // The android_main thread stays attached for the whole app life, so local references made
            // by `f` (arrays, classes) must be freed per call or they pile up with every save/share.
            env.with_local_frame(LOCAL_FRAME_CAPACITY, |env| f(env, activity.as_ref()))
        })
    }

    fn register_natives(&self) -> jni::errors::Result<()> {
        self.with_activity(|env, activity| {
            let class = env.get_object_class(activity)?;
            // SAFETY: every NativeMethod comes from `native_method!`, which checks the Rust signature
            // against the Java signature at compile time.
            unsafe { env.register_native_methods(&class, &NATIVES) }
        })
    }

    /// Loads the recognition models from the APK assets on the `models` thread, once per process.
    fn load_models(&self) {
        static STARTED: Once = Once::new();
        STARTED.call_once(|| {
            let assets = self.app.asset_manager();
            let spawned = std::thread::Builder::new()
                .name("models".to_owned())
                .spawn(move || {
                    let started = Instant::now();
                    let loaded = catch_unwind(AssertUnwindSafe(|| {
                        Recognizer::load(&|name| {
                            let path = CString::new(format!("models/{name}"))
                                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
                            let asset = assets
                                .open(&path)
                                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                            read_limited(asset, MAX_ASSET_BYTES)
                        })
                    }));
                    let model = match loaded {
                        Ok(Ok(model)) => {
                            log::info!(
                                "recognition: ready version={RECOGNITION_VERSION} ms={}",
                                started.elapsed().as_millis()
                            );
                            if let Some(error) = model.scene_load_error() {
                                log::error!("recognition: scenes unavailable: {error}");
                            }
                            Some(Arc::new(model))
                        }
                        Ok(Err(error)) => {
                            log::error!("recognition: unavailable: {error}");
                            None
                        }
                        Err(_) => {
                            log::error!("recognition: unavailable: loading panicked");
                            None
                        }
                    };
                    // Only this thread sets the value, so it cannot be set already.
                    let _ = RECOGNIZER.set(model);
                });
            if let Err(error) = spawned {
                log::error!("recognition: unavailable: cannot start the loader: {error}");
                // The closure was dropped without running, so nothing else sets the value.
                let _ = RECOGNIZER.set(None);
            }
        });
    }

    /// Calls the Kotlin method `name(jpeg: ByteArray)`; it returns at once and reports the result
    /// later through `nativeSaved` / `nativeShared`.
    fn hand_over(&self, method: &jni::strings::JNIStr, jpeg: &[u8]) -> jni::errors::Result<()> {
        self.with_activity(|env, activity| {
            let bytes = env.byte_array_from_slice(jpeg)?;
            env.call_method(
                activity,
                method,
                jni_sig!((jpeg: jbyte[]) -> void),
                &[JValue::Object(&bytes)],
            )?;
            Ok(())
        })
    }

    /// Calls a `() -> void` method on the Activity; failures are only logged.
    fn call_void(&self, name: &jni::strings::JNIStr) {
        let result = self.with_activity(|env, activity| {
            env.call_method(activity, name, jni_sig!(() -> void), &[])?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("JNI call failed: {error}");
        }
    }
}

impl Platform for AndroidPlatform {
    fn place_pack_fetch(&self) -> Option<crate::place_packages::Fetch> {
        let activity = self
            .with_activity(|env, activity| env.new_global_ref(activity))
            .ok()?;
        // Kotlin: `readPlacePack(address: String, limit: Int): ByteArray`, JNI signature
        // `(Ljava/lang/String;I)[B`; blocks and reports through `nativePlaceProgress` on this thread.
        Some(Box::new(move |url, max, control| {
            let _current = CurrentTransfer::enter(control.clone());
            let frame = JavaVM::singleton().and_then(|vm| {
                vm.attach_current_thread(|env| {
                    env.with_local_frame(LOCAL_FRAME_CAPACITY, |env| {
                        let url = env.new_string(url)?;
                        let count = i32::try_from(max).unwrap_or(i32::MAX);
                        let response = env
                            .call_method(
                                activity.as_ref(),
                                jni_str!("readPlacePack"),
                                jni_sig!((JString, jint) -> jbyte[]),
                                &[JValue::Object(url.as_ref()), JValue::Int(count)],
                            )?
                            .l()?;
                        let response = env.cast_local::<JByteArray>(response)?;
                        env.convert_byte_array(&response)
                    })
                })
            });
            match frame {
                Ok(frame) => parse_frame(frame),
                Err(error) => {
                    log::error!("cannot read a place pack: {error}");
                    Err(FetchError::Transport)
                }
            }
        }))
    }
    fn cancel_place_pack(&self) {
        // Kotlin: `cancelPlacePack()`, returns at once.
        self.call_void(jni_str!("cancelPlacePack"));
    }
    fn swiss_place_asset(&self) -> Box<dyn FnOnce() -> io::Result<Vec<u8>> + Send> {
        let assets = self.app.asset_manager();
        Box::new(move || {
            let asset = assets
                .open(c"places/CH.dat")
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            read_limited(asset, crate::place_data::MAX_BYTES as u64)
        })
    }
    fn pick_images(&self, max: usize) {
        let max = i32::try_from(max).unwrap_or(i32::MAX);
        let result = self.with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("pickImages"),
                jni_sig!((max: jint) -> void),
                &[JValue::Int(max)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot open the photo picker: {error}");
            post_event(pick_failed_event());
        }
    }

    fn save_to_gallery(&self, jpeg: Vec<u8>) {
        if let Err(error) = self.hand_over(jni_str!("saveToGallery"), &jpeg) {
            log::error!("cannot hand the collage to MediaStore: {error}");
            post_event(PlatformEvent::Saved(Err(texts::SAVE_FAILED.to_owned())));
        }
    }

    fn share_supported(&self) -> bool {
        true
    }

    fn restored_after_close(&self) -> bool {
        self.collage_lost
    }

    fn set_collage_open(&self, open: bool) {
        let result = self.with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("setCollageOpen"),
                jni_sig!((open: jboolean) -> void),
                &[JValue::Bool(open)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot set collage state: {error}");
        }
    }

    fn share(&self, jpeg: Vec<u8>) {
        if let Err(error) = self.hand_over(jni_str!("share"), &jpeg) {
            log::error!("cannot open the share sheet: {error}");
            post_event(PlatformEvent::Shared(Err(texts::SHARE_FAILED.to_owned())));
        }
    }

    fn share_saved(&self) {
        let result = self.with_activity(|env, activity| {
            env.call_method(activity, jni_str!("shareSaved"), jni_sig!(() -> void), &[])?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot open the share sheet: {error}");
            post_event(PlatformEvent::Shared(Err(texts::SHARE_FAILED.to_owned())));
        }
    }

    fn data_dir(&self) -> Option<std::path::PathBuf> {
        self.app.internal_data_path()
    }

    /// Calls Kotlin `forgetPicked(paths: Array<String>)`, JNI signature `([Ljava/lang/String;)V`. Kotlin
    /// validates every path and deletes on its io executor; nothing waits for an answer.
    fn forget_images(&self, paths: Vec<PathBuf>) {
        let names: Vec<String> = paths
            .into_iter()
            .filter_map(|path| match path.into_os_string().into_string() {
                Ok(name) => Some(name),
                Err(_) => {
                    log::error!("skipping a cached image path that is not valid UTF-8");
                    None
                }
            })
            .collect();
        if names.is_empty() {
            return;
        }
        log::info!("forgetting {} cached images", names.len());
        let result = self.with_activity(|env, activity| {
            let empty = env.new_string("")?;
            let array = JObjectArray::<JString>::new(env, names.len(), &empty)?;
            for (index, name) in names.iter().enumerate() {
                let value = env.new_string(name)?;
                array.set_element(env, index, &value)?;
            }
            env.call_method(
                activity,
                jni_str!("forgetPicked"),
                jni_sig!((paths: java.lang.String[]) -> void),
                &[JValue::Object(&array)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot forget cached images: {error}");
        }
    }

    fn close_app(&self) {
        self.call_void(jni_str!("finish"));
    }
    /// Reads the Kotlin `galleryAccessFacts` permission flags.
    fn gallery_access(&self) -> AccessFacts {
        let result = self.with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("galleryAccessFacts"),
                jni_sig!(() -> jint),
                &[],
            )?
            .i()
        });
        match result {
            Ok(bits) => access_facts(bits),
            Err(error) => {
                log::error!("cannot read gallery permissions: {error}");
                AccessFacts::default()
            }
        }
    }

    /// Asks Kotlin `requestGalleryAccess` to open the photo permission dialog.
    fn request_gallery_access(&self) {
        self.call_void(jni_str!("requestGalleryAccess"));
    }

    /// Asks Kotlin `requestLocationAccess` to open the separate location permission dialog.
    fn request_location_access(&self) {
        self.call_void(jni_str!("requestLocationAccess"));
    }

    /// Opens Android settings through Kotlin `openAppSettings`.
    fn open_app_settings(&self) {
        self.call_void(jni_str!("openAppSettings"));
    }

    /// Starts the background Kotlin `scanGallery` operation.
    fn scan_gallery(
        &self,
        token: u64,
        with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    ) {
        let (ids, stamps): (Vec<_>, Vec<_>) = known
            .iter()
            .filter_map(|photo| i64::try_from(photo.id).ok().map(|id| (id, photo.stamp)))
            .unzip();
        let max = i32::try_from(window.max_photos).unwrap_or(i32::MAX);
        let Ok(jni_token) = i64::try_from(token) else {
            log::error!("gallery scan token out of range");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
            return;
        };
        let result = self.with_activity(|env, activity| {
            let id_array = env.new_long_array(ids.len())?;
            id_array.set_region(env, 0, &ids)?;
            let stamp_array = env.new_long_array(stamps.len())?;
            stamp_array.set_region(env, 0, &stamps)?;
            env.call_method(
                activity,
                jni_str!("scanGallery"),
                jni_sig!((token: jlong, location: jboolean, since: jlong, max: jint, ids: jlong[], stamps: jlong[]) -> void),
                &[
                    JValue::Long(jni_token),
                    JValue::Bool(with_location),
                    JValue::Long(window.since_utc_ms),
                    JValue::Int(max),
                    JValue::Object(&id_array),
                    JValue::Object(&stamp_array),
                ],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot start the gallery scan: {error}");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
        }
    }

    fn gallery_version(&self) -> Option<String> {
        let result = self.with_activity(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("galleryVersion"),
                    jni_sig!(() -> java.lang.String),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            let value = env.cast_local::<JString>(value)?;
            Ok(Some(value.try_to_string(env)?))
        });
        match result {
            Ok(version) => version,
            Err(error) => {
                log::error!("cannot read gallery version: {error}");
                None
            }
        }
    }

    /// Starts the background Kotlin `analyseOlder` operation.
    fn analyse_older(
        &self,
        token: u64,
        with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    ) {
        let max = i32::try_from(window.max_photos).unwrap_or(i32::MAX);
        let (ids, stamps): (Vec<_>, Vec<_>) = known
            .iter()
            .filter_map(|photo| i64::try_from(photo.id).ok().map(|id| (id, photo.stamp)))
            .unzip();
        let result = i64::try_from(token).ok().map(|jni_token| {
            self.with_activity(|env, activity| {
                let id_array = env.new_long_array(ids.len())?;
                id_array.set_region(env, 0, &ids)?;
                let stamp_array = env.new_long_array(stamps.len())?;
                stamp_array.set_region(env, 0, &stamps)?;
                env.call_method(
                    activity,
                    jni_str!("analyseOlder"),
                    jni_sig!((token: jlong, location: jboolean, since: jlong, max: jint, ids: jlong[], stamps: jlong[]) -> void),
                    &[
                        JValue::Long(jni_token),
                        JValue::Bool(with_location),
                        JValue::Long(window.since_utc_ms),
                        JValue::Int(max),
                        JValue::Object(&id_array),
                        JValue::Object(&stamp_array),
                    ],
                )?;
                Ok(())
            })
        });
        if !matches!(result, Some(Ok(()))) {
            log::error!("cannot start analysing older photos");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
        }
    }

    /// Starts the background Kotlin `readLocations` operation.
    fn read_locations(&self, token: u64, window: Option<ScanWindow>, known: &[KnownPhoto]) {
        let all_photos = window.is_none();
        let since = window.map_or(0, |window| window.since_utc_ms);
        let max = window.map_or(0, |window| {
            i32::try_from(window.max_photos).unwrap_or(i32::MAX)
        });
        let (ids, stamps): (Vec<_>, Vec<_>) = known
            .iter()
            .filter_map(|photo| i64::try_from(photo.id).ok().map(|id| (id, photo.stamp)))
            .unzip();
        let Ok(jni_token) = i64::try_from(token) else {
            log::error!("gallery scan token out of range");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
            return;
        };
        let result = self.with_activity(|env, activity| {
            let id_array = env.new_long_array(ids.len())?;
            id_array.set_region(env, 0, &ids)?;
            let stamp_array = env.new_long_array(stamps.len())?;
            stamp_array.set_region(env, 0, &stamps)?;
            env.call_method(
                activity,
                jni_str!("readLocations"),
                jni_sig!((token: jlong, since: jlong, max: jint, all: jboolean, ids: jlong[], stamps: jlong[]) -> void),
                &[
                    JValue::Long(jni_token),
                    JValue::Long(since),
                    JValue::Int(max),
                    JValue::Bool(all_photos),
                    JValue::Object(&id_array),
                    JValue::Object(&stamp_array),
                ],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot start reading photo locations: {error}");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
        }
    }

    /// Sends a bounded priority request to Kotlin `prepareThumbnails`.
    fn prepare_thumbnails(&self, ids: &[u64], with_location: bool) {
        let ids: Vec<_> = ids
            .iter()
            .filter_map(|id| i64::try_from(*id).ok())
            .take(MAX_THUMBNAIL_REQUEST)
            .collect();
        if ids.is_empty() {
            return;
        }
        let result = self.with_activity(|env, activity| {
            let array = env.new_long_array(ids.len())?;
            array.set_region(env, 0, &ids)?;
            env.call_method(
                activity,
                jni_str!("prepareThumbnails"),
                jni_sig!((ids: jlong[], location: jboolean) -> void),
                &[JValue::Object(&array), JValue::Bool(with_location)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot start gallery thumbnail preparation: {error}");
        }
    }

    /// Starts Kotlin `loadLargeImages`. A failed call only leaves the small preview in place.
    fn load_large_images(&self, token: u64, ids: &[u64], edge: u32) {
        let Ok(token) = i64::try_from(token) else {
            log::error!("large preview token out of range");
            return;
        };
        let ids: Vec<_> = ids
            .iter()
            .filter_map(|id| i64::try_from(*id).ok())
            .take(collage_core::MAX_IMAGES)
            .collect();
        let edge = i32::try_from(edge).unwrap_or(i32::MAX);
        let result = self.with_activity(|env, activity| {
            let array = env.new_long_array(ids.len())?;
            array.set_region(env, 0, &ids)?;
            env.call_method(
                activity,
                jni_str!("loadLargeImages"),
                jni_sig!((token: jlong, ids: jlong[], edge: jint) -> void),
                &[
                    JValue::Long(token),
                    JValue::Object(&array),
                    JValue::Int(edge),
                ],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot load the large preview: {error}");
        }
    }

    fn cancel_large_images(&self) {
        self.call_void(jni_str!("cancelLargeImages"));
    }

    /// Opens selected gallery IDs through Kotlin `openPhotos`.
    fn open_photos(&self, ids: &[u64]) {
        let ids: Vec<_> = ids
            .iter()
            .filter_map(|id| i64::try_from(*id).ok())
            .take(collage_core::MAX_IMAGES)
            .collect();
        if ids.is_empty() {
            post_event(pick_failed_event());
            return;
        }
        let result = self.with_activity(|env, activity| {
            let array = env.new_long_array(ids.len())?;
            array.set_region(env, 0, &ids)?;
            env.call_method(
                activity,
                jni_str!("openPhotos"),
                jni_sig!((ids: jlong[]) -> void),
                &[JValue::Object(&array)],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            log::error!("cannot open gallery photos: {error}");
            post_event(pick_failed_event());
        }
    }

    /// Requests cancellation and cache cleanup through Kotlin `cancelGalleryScan`.
    fn cancel_gallery_scan(&self) {
        self.call_void(jni_str!("cancelGalleryScan"));
    }

    /// Reads the device's offset in minutes from Kotlin `localUtcOffsetMin`.
    fn local_utc_offset_min(&self) -> i16 {
        let result = self.with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("localUtcOffsetMin"),
                jni_sig!(() -> jint),
                &[],
            )?
            .i()
        });
        match result {
            Ok(value) => value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            Err(error) => {
                log::error!("cannot read the device UTC offset: {error}");
                0
            }
        }
    }
}

// jni 0.22.4's macro expansion calls AtomicBool::fetch_update (deprecated since Rust 1.99).
#[allow(deprecated)]
const NATIVES: [jni::NativeMethod<'static>; 16] = [
    native_method! {
        fn native_place_progress(received: jlong) -> jboolean,
        fn = native_place_progress,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_large_image(token: jlong, id: jlong, width: jint, height: jint, pixels: jbyte[]),
        fn = native_large_image,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_back_pressed(),
        fn = native_back_pressed,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_images_picked(paths: java.lang.String[], failed: jint),
        fn = native_images_picked,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_pick_copying(),
        fn = native_pick_copying,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_pick_failed(),
        fn = native_pick_failed,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_saved(ok: jboolean),
        fn = native_saved,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_shared(ok: jboolean),
        fn = native_shared,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_gallery_access(facts: jint),
        fn = native_gallery_access,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_gallery_batch(kind: jint, data: jlong[], strings: java.lang.String[], dir: java.lang.String),
        fn = native_gallery_batch,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_gallery_progress(token: jlong, done: jint, total: jint),
        fn = native_gallery_progress,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_gallery_scan_done(token: jlong, complete: jboolean),
        fn = native_gallery_scan_done,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_analyse(pixels: jbyte[], width: jint, height: jint) -> jlong[],
        fn = native_analyse,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_front_camera(head: jbyte[], length: jint) -> jint,
        fn = native_front_camera,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_large_runs() -> jlong,
        fn = native_large_runs,
        error_policy = LogErrorAndDefault
    },
    native_method! {
        fn native_colors(pixels: jbyte[], width: jint, height: jint) -> jlong[],
        fn = native_colors,
        error_policy = LogErrorAndDefault
    },
];

/// Bytes received by the running download, reported synchronously by the Kotlin call on the
/// package worker; touches no UI objects. `false` tells Kotlin to stop.
fn native_place_progress<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    received: i64,
) -> jni::errors::Result<bool> {
    let received = usize::try_from(received).ok();
    Ok(TRANSFER.with(|current| {
        current
            .borrow()
            .as_ref()
            .zip(received)
            .is_some_and(|(control, received)| control.progress(received, Instant::now()).is_ok())
    }))
}

/// Back gesture seen by Kotlin; JNI natives never touch Slint objects, they only post an event.
fn native_back_pressed<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<()> {
    post_event(PlatformEvent::BackPressed);
    Ok(())
}

/// Cache copies of the picked images (empty array = cancelled), reported by Kotlin.
fn native_images_picked<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    paths: JObjectArray<'local, JString<'local>>,
    failed: i32,
) -> jni::errors::Result<()> {
    let count = paths.len(env)?;
    let mut list = Vec::with_capacity(count);
    for index in 0..count {
        list.push(paths.get_element(env, index)?.try_to_string(env)?);
    }
    log::info!("picked images: {}, failed copies: {failed}", list.len());
    if failed > 0 {
        log::error!("{failed} picked images could not be copied");
    }
    post_event(images_picked_event(list, failed));
    Ok(())
}

/// The user picked images; Kotlin starts copying them into the cache.
fn native_pick_copying<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<()> {
    post_event(PlatformEvent::PickCopying);
    Ok(())
}

/// Kotlin could not start the photo picker or its I/O worker.
fn native_pick_failed<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<()> {
    log::error!("photo picker failed");
    post_event(pick_failed_event());
    Ok(())
}

/// Kotlin finished (or failed) writing the collage to MediaStore.
fn native_saved<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    ok: bool,
) -> jni::errors::Result<()> {
    log::info!("saved to gallery: {ok}");
    post_event(saved_event(ok));
    Ok(())
}

/// Kotlin opened (or failed to open) the share sheet.
fn native_shared<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    ok: bool,
) -> jni::errors::Result<()> {
    log::info!("share sheet opened: {ok}");
    post_event(shared_event(ok));
    Ok(())
}

/// Kotlin reports a change in gallery access.
fn native_gallery_access<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    facts: i32,
) -> jni::errors::Result<()> {
    post_event(PlatformEvent::GalleryAccessChanged(access_facts(facts)));
    Ok(())
}

/// Kotlin reports a gallery batch. Check lengths before copying across JNI.
fn native_gallery_batch<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    kind: i32,
    data: JLongArray<'local>,
    strings: JObjectArray<'local, JString<'local>>,
    dir: JString<'local>,
) -> jni::errors::Result<()> {
    let values = data.len(env)?;
    let count = strings.len(env)?;
    if !batch_shape_is_valid(kind, values, count) {
        log::warn!(
            "discarding malformed gallery batch: kind {kind}, {values} values, {count} strings"
        );
        return Ok(());
    }
    let mut words = vec![0; values];
    data.get_region(env, 0, &mut words)?;
    let mut dictionary = Vec::with_capacity(count);
    for index in 0..count {
        dictionary.push(
            env.with_local_frame(2, |env| strings.get_element(env, index)?.try_to_string(env))?,
        );
    }
    let dir = dir.try_to_string(env)?;
    if let Some(event) = gallery_batch_event(kind, &words, &dictionary, &dir) {
        post_event(event);
    } else {
        log::warn!("discarding invalid gallery batch: {values} values, {count} strings");
    }
    Ok(())
}

/// Kotlin reports how many photos of the running pass are finished.
fn native_gallery_progress<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    token: i64,
    done: i32,
    total: i32,
) -> jni::errors::Result<()> {
    match gallery_progress_event(token, done, total) {
        Some(event) => post_event(event),
        None => log::warn!("discarding invalid scan progress"),
    }
    Ok(())
}

/// Kotlin decoded one photo of the large preview; `pixels` is null if it cannot be read.
fn native_large_image<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    token: i64,
    id: i64,
    width: i32,
    height: i32,
    pixels: JByteArray<'local>,
) -> jni::errors::Result<()> {
    // Check the size before copying the buffer out of the JVM.
    let rgba = if !pixels.is_null() && large_size_is_valid(width, height, pixels.len(env)?) {
        Some(env.convert_byte_array(&pixels)?)
    } else {
        None
    };
    match large_image_event(token, id, width, height, rgba) {
        Some(event) => post_event(event),
        None => log::warn!("discarding a large preview photo with an invalid token or id"),
    }
    Ok(())
}

/// Kotlin reports a terminal result for the gallery pass.
fn native_gallery_scan_done<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
    token: i64,
    complete: bool,
) -> jni::errors::Result<()> {
    match u64::try_from(token) {
        Ok(token) => post_event(PlatformEvent::GalleryScanDone { token, complete }),
        Err(_) => log::warn!("discarding a scan result with an invalid token"),
    }
    Ok(())
}

/// Analyses one RGBA preview on the calling Kotlin worker and returns
/// `[faces, area in millionths, nine scene scores in millionths]` (see [`analysis_words`]); unknown
/// values are -1. Returns data only and never touches UI objects.
fn native_analyse<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    pixels: JByteArray<'local>,
    width: i32,
    height: i32,
) -> jni::errors::Result<JLongArray<'local>> {
    let mut result = analysis_words(Analysis::default());
    // Check the sizes before copying the buffer out of the JVM.
    if analyse_input_is_valid(width, height, pixels.len(env)?)
        && let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height))
    {
        let recognizer = RECOGNIZER.wait().as_deref();
        let rgba = env.convert_byte_array(&pixels)?;
        result = recognise_words(recognizer, &rgba, width, height);
        if let Some(failure) = recognizer.and_then(Recognizer::take_failure) {
            log::error!("recognition: analysis failed: {failure}");
        }
    }
    let words = env.new_long_array(result.len())?;
    words.set_region(env, 0, &result)?;
    Ok(words)
}

/// Measures the colours of one RGBA preview on the calling Kotlin worker (see [`color_words`]); for the
/// background pass, which writes no thumbnail to measure them from. Returns data only.
fn native_colors<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    pixels: JByteArray<'local>,
    width: i32,
    height: i32,
) -> jni::errors::Result<JLongArray<'local>> {
    let mut result = color_words(&[], 0, 1);
    // Check the sizes before copying the buffer out of the JVM.
    if analyse_input_is_valid(width, height, pixels.len(env)?)
        && let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height))
    {
        result = color_words(&env.convert_byte_array(&pixels)?, width, height);
    }
    let words = env.new_long_array(result.len())?;
    words.set_region(env, 0, &result)?;
    Ok(words)
}

/// Reads the lens name from the start of one photo file on the calling Kotlin worker; see
/// [`front_camera_code`] for the result. Returns data only and never touches UI objects.
fn native_front_camera<'local>(
    env: &mut Env<'local>,
    _this: JObject<'local>,
    head: JByteArray<'local>,
    length: i32,
) -> jni::errors::Result<i32> {
    // Check the size before copying the buffer out of the JVM.
    if head.len(env)? > EXIF_HEAD_BYTES {
        return Ok(0);
    }
    Ok(front_camera_code(&env.convert_byte_array(&head)?, length))
}

/// Calls of the large scene model since the models were loaded, for the scan log. Does not wait
/// for the models.
fn native_large_runs<'local>(
    _env: &mut Env<'local>,
    _this: JObject<'local>,
) -> jni::errors::Result<i64> {
    let runs = RECOGNIZER
        .get()
        .and_then(Option::as_deref)
        .map_or(0, Recognizer::large_runs);
    Ok(i64::try_from(runs).unwrap_or(i64::MAX))
}
