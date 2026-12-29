package ch.staeheli.dimuli

import android.Manifest
import android.app.NativeActivity
import android.content.ClipData
import android.content.ContentUris
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import java.io.File
import java.io.IOException
import java.util.TimeZone
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import kotlin.math.floor
import kotlin.math.min
import kotlin.math.sqrt

/** Thin host for the Rust app (libdimuli.so); all logic lives on the Rust side. */
class MainActivity : NativeActivity() {
    private var backCallback: OnBackInvokedCallback? = null
    @Volatile private var collageOpen = false
    @Volatile private var collageLost = false
    /** MediaStore URI of the last collage saved by [saveToGallery]; null after a failed save or if none. */
    @Volatile private var lastSavedUri: Uri? = null

    /** The connection of the running place download, so that [cancelPlacePack] can end a blocked read. */
    @Volatile private var placeConnection: javax.net.ssl.HttpsURLConnection? = null

    /** Single worker for file copies; never block the UI thread with I/O. */
    private val io = Executors.newSingleThreadExecutor()

    /** Lets the scanner reach the native recogniser; the JNI function itself is in the bridge region. */
    private val recognizer = object : Recognizer {
        override fun analyse(pixels: ByteArray, width: Int, height: Int): LongArray? =
            analyseNatively(pixels, width, height)

        override fun colors(pixels: ByteArray, width: Int, height: Int): LongArray? =
            colorsNatively(pixels, width, height)

        override fun largeRuns(): Long = largeRunsNatively()

        override fun frontCamera(head: ByteArray, length: Int): Int = frontCameraNatively(head, length)
    }

    /** Created on first use (the cache dir needs an attached context); one per activity, shut down in [onDestroy]. */
    private val scannerHolder = lazy { GalleryScanner(this, SCAN_WORKERS, recognizer) }
    private val scanner: GalleryScanner get() = scannerHolder.value

    /** Forwards scanner output to Rust. Runs on scanner threads, never on the android_main thread. */
    private val gallerySink = object : GalleryScanner.Sink {
        override fun batch(kind: Int, data: LongArray, strings: Array<String>, dir: String) {
            native { nativeGalleryBatch(kind, data, strings, dir) }
        }

        override fun progress(token: Long, done: Int, total: Int) {
            native { nativeGalleryProgress(token, done, total) }
        }

        override fun done(token: Long, complete: Boolean) {
            native { nativeGalleryScanDone(token, complete) }
        }
    }

    /** Photos of the large suggestion preview; one per activity, shut down in [onDestroy]. */
    private val largeHolder = lazy {
        LargeImageLoader(
            contentResolver,
            // An opened card comes before the background analysis.
            busy = { if (it) scanner.hold() else scanner.release() },
        ) { token, id, width, height, rgba ->
            native { nativeLargeImage(token, id, width, height, rgba) }
        }
    }

    /**
     * Picker URI string -> cache copy for every image the Rust side may still use. Touched only on [io].
     * Copies survive further picks (append); [forgetPicked] removes them.
     */
    private val selection = LinkedHashMap<String, File>()

    /** Next number for `img-<n>`; only grows, so a name is never reused within the process. Touched only on [io]. */
    private var nextImage = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        collageLost = savedInstanceState?.getBoolean(KEY_COLLAGE_OPEN, false) == true
        super.onCreate(savedInstanceState)
        // From API 35 with targetSdk 37 edge-to-edge is enforced; API 33/34 need the opt-in (D-07).
        if (Build.VERSION.SDK_INT < 35) enableEdgeToEdgeLegacy()
        // Copies left over after process death; picks only start from the start screen, where no
        // collage still uses them.
        io.execute {
            File(cacheDir, "picked").deleteRecursively()
            File(cacheDir, "share").deleteRecursively()
            // Creating the scanner queues its start-up thumbnail cleanup on its own FIFO executor, before any
            // scan. Done here so the cleanup runs at every start, also with suggestions off, and off the
            // main thread. It does not touch the scan generation.
            scannerHolder.value
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putBoolean(KEY_COLLAGE_OPEN, collageOpen)
    }

    @Suppress("DEPRECATION")
    private fun enableEdgeToEdgeLegacy() = window.setDecorFitsSystemWindows(false)

    override fun onStart() {
        super.onStart()
        // Before onResume reports the access, on which Rust continues a stopped scan.
        if (scannerHolder.isInitialized()) scanner.resume()
        if (largeHolder.isInitialized()) largeHolder.value.resume()
    }

    override fun onResume() {
        super.onResume()
        // The user may have changed access in the system settings; report the raw facts every time.
        reportGalleryAccess()
    }

    override fun onStop() {
        super.onStop()
        // Nobody sees suggestions now; stop the scan and accept none until onStart (Rust restarts it on the
        // next resume if needed).
        scanner.pause()
        if (largeHolder.isInitialized()) largeHolder.value.pause()
    }

    @Suppress("OVERRIDE_DEPRECATION")
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST_GALLERY || requestCode == REQUEST_LOCATION) reportGalleryAccess()
    }

    private fun reportGalleryAccess() = native { nativeGalleryAccess(galleryAccessFacts()) }

    override fun onDestroy() {
        backCallback?.let { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
        backCallback = null
        cancelPlacePack()
        if (scannerHolder.isInitialized()) scanner.shutdown()
        if (largeHolder.isInitialized()) largeHolder.value.shutdown()
        io.shutdown()
        super.onDestroy()
    }

    // region JNI bridge
    // Rust -> Kotlin (called on the android_main thread; must return immediately)

    /** Rust: AndroidPlatform (android_main), JNI signature ()Z. */
    fun collageLostOnRestart(): Boolean = collageLost

    /** Rust: AndroidPlatform::set_collage_open, JNI signature (Z)V. */
    fun setCollageOpen(open: Boolean) { collageOpen = open }

    /**
     * Rust: `installBackCallback() -> void` (`call_void` in platform/android.rs), called after
     * `slint::android::init` so our callback is registered after Slint's own.
     */
    fun installBackCallback() = runOnUiThread {
        if (backCallback != null) return@runOnUiThread
        val callback = OnBackInvokedCallback { native { nativeBackPressed() } }
        onBackInvokedDispatcher.registerOnBackInvokedCallback(
            OnBackInvokedDispatcher.PRIORITY_DEFAULT,
            callback,
        )
        backCallback = callback
    }

    /**
     * Rust: `forgetPicked(paths: String[]) -> void` (`AndroidPlatform::forget_images` in platform/android.rs),
     * JNI signature `([Ljava/lang/String;)V`. Returns at once; on [io] it deletes the cache copies Rust no
     * longer uses and drops them from [selection]. Only files directly in `cacheDir/picked` named
     * `img-<digits>` are touched, whatever Rust sends; anything else is skipped.
     */
    fun forgetPicked(paths: Array<String>) {
        val requested = paths.copyOf()
        try {
            io.execute { forgetPickedNow(requested) }
        } catch (e: RejectedExecutionException) {
            Log.w(TAG, "activity is shutting down, not forgetting cached images")
        }
    }

    private fun forgetPickedNow(paths: Array<String>) {
        var forgotten = 0
        try {
            val dir = File(cacheDir, "picked").canonicalFile
            for (path in paths) {
                try {
                    val file = File(path).canonicalFile
                    if (file.parentFile != dir || !PICKED_NAME.matches(file.name)) {
                        Log.w(TAG, "not forgetting a path outside the picked cache")
                        continue
                    }
                    if (file.exists() && file.delete()) forgotten++
                    selection.values.removeAll { it.canonicalFile == file }
                } catch (e: IOException) {
                    Log.w(TAG, "cannot resolve a cached image path: ${e.javaClass.simpleName}")
                } catch (e: SecurityException) {
                    Log.w(TAG, "cannot delete a cached image: ${e.javaClass.simpleName}")
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "forgetting cached images failed: ${e.javaClass.simpleName}")
        }
        Log.i(TAG, "forgot $forgotten cached images")
    }

    /**
     * Rust: `pickImages(max: Int) -> void` (`AndroidPlatform::pick_images` in platform/android.rs),
     * JNI signature `(I)V`. Opens the system Photo Picker; the result arrives in [onActivityResult].
     */
    fun pickImages(max: Int) = runOnUiThread {
        try {
            val intent = Intent(MediaStore.ACTION_PICK_IMAGES).setType("image/*")
            val limit = max.coerceAtMost(MediaStore.getPickImagesMaxLimit())
            // A value above the platform limit makes the picker return RESULT_CANCELED, and the
            // extra must be greater than 1 anyway.
            if (limit > 1) intent.putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, limit)
            startActivityForResult(intent, REQUEST_PICK)
        } catch (e: RuntimeException) {
            // ActivityNotFound, Security and IllegalState all mean: no picker result will come.
            Log.e(TAG, "cannot open the photo picker: ${e.javaClass.simpleName}")
            native { nativePickFailed() }
        }
    }

    /**
     * Rust: `saveToGallery(jpeg: ByteArray) -> void` (`AndroidPlatform::save_to_gallery` in
     * platform/android.rs), JNI signature `([B)V`. Returns at once; the write runs on [io] and the
     * outcome is reported through [nativeSaved]. MediaStore needs no permission for own inserts.
     */
    fun saveToGallery(jpeg: ByteArray) = runOnIo({ native { nativeSaved(false) } }) {
        // A new save replaces the remembered file; a failed one must not leave an older file shareable,
        // because Rust forgets its fingerprint on any failed save.
        lastSavedUri = null
        var uri: Uri? = null
        val ok = try {
            val values = ContentValues().apply {
                put(MediaStore.Images.Media.DISPLAY_NAME, "dimuli-${System.currentTimeMillis() / 1000}.jpg")
                put(MediaStore.Images.Media.MIME_TYPE, "image/jpeg")
                put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/dimuli")
                put(MediaStore.Images.Media.IS_PENDING, 1)
            }
            val collection = MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            val inserted = contentResolver.insert(collection, values) ?: throw java.io.IOException("no row")
            uri = inserted
            val stream = contentResolver.openOutputStream(inserted) ?: throw java.io.IOException("no stream")
            stream.use { it.write(jpeg) }
            val done = ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }
            // Without the update the row stays pending and invisible; treat it as a failed save.
            if (contentResolver.update(inserted, done, null, null) != 1) throw java.io.IOException("cannot publish")
            true
        } catch (e: Exception) {
            Log.e(TAG, "save failed: ${e.javaClass.simpleName}")
            // Only the row created by this call; never an existing gallery image.
            uri?.let {
                try {
                    contentResolver.delete(it, null, null)
                } catch (d: Exception) {
                    Log.e(TAG, "cannot remove half-written row: ${d.javaClass.simpleName}")
                }
            }
            false
        }
        if (ok) lastSavedUri = uri
        // Reported outside the try: a failure while reporting must not delete the finished row.
        native { nativeSaved(ok) }
    }

    /**
     * Rust: `share_saved() -> void` (`AndroidPlatform::share_saved` in platform/android.rs), JNI signature
     * `()V`. Opens the chooser for the gallery file written by the last successful [saveToGallery] (no copy
     * in the cache). Returns at once; checks on [io] that the row still exists (the user may have deleted
     * it) and opens the chooser on the UI thread. The outcome is always reported through [nativeShared].
     */
    fun shareSaved() = runOnIo({ native { nativeShared(false) } }) {
        val uri = lastSavedUri
        val exists = uri != null && try {
            contentResolver.query(uri, arrayOf(MediaStore.Images.Media._ID), null, null, null)?.use { it.moveToFirst() } == true
        } catch (e: Exception) {
            Log.e(TAG, "cannot check the saved image: ${e.javaClass.simpleName}")
            false
        }
        if (uri == null || !exists) {
            Log.w(TAG, "saved image is gone")
            lastSavedUri = null
            native { nativeShared(false) }
            return@runOnIo
        }
        runOnUiThread {
            try {
                val send = Intent(Intent.ACTION_SEND).apply {
                    type = "image/jpeg"
                    putExtra(Intent.EXTRA_STREAM, uri)
                    clipData = ClipData.newRawUri(null, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                startActivity(Intent.createChooser(send, null))
                native { nativeShared(true) }
            } catch (e: RuntimeException) {
                Log.e(TAG, "cannot open the share sheet: ${e.javaClass.simpleName}")
                native { nativeShared(false) }
            }
        }
    }

    /**
     * Rust: `share(jpeg: ByteArray) -> void` (`AndroidPlatform::share` in platform/android.rs), JNI
     * signature `([B)V`. Returns at once; writes `cacheDir/share/dimuli-<millis>.jpg` on [io], then opens
     * the system chooser on the UI thread. The file stays (the receiver reads it asynchronously); earlier
     * share files are deleted before the next share, so an old grant never reads a newer collage. The outcome is reported through [nativeShared].
     */
    fun share(jpeg: ByteArray) = runOnIo({ native { nativeShared(false) } }) {
        val name: String
        try {
            val dir = File(cacheDir, "share")
            if (!dir.isDirectory && !dir.mkdirs()) throw java.io.IOException("cannot create share dir")
            dir.listFiles()?.forEach { if (ShareProvider.isShareName(it.name)) it.delete() }
            name = ShareProvider.newName()
            File(dir, name).writeBytes(jpeg)
        } catch (e: Exception) {
            Log.e(TAG, "cannot write the share file: ${e.javaClass.simpleName}")
            native { nativeShared(false) }
            return@runOnIo
        }
        runOnUiThread {
            try {
                val uri = ShareProvider.uri(name)
                val send = Intent(Intent.ACTION_SEND).apply {
                    type = "image/jpeg"
                    putExtra(Intent.EXTRA_STREAM, uri)
                    clipData = ClipData.newRawUri(null, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                startActivity(Intent.createChooser(send, null))
                native { nativeShared(true) }
            } catch (e: RuntimeException) {
                // ActivityNotFound, Security and IllegalState: the chooser did not open.
                Log.e(TAG, "cannot open the share sheet: ${e.javaClass.simpleName}")
                native { nativeShared(false) }
            }
        }
    }

    /**
     * Rust: `galleryAccessFacts() -> int` (`AndroidPlatform::gallery_access`), JNI signature `()I`.
     * Bit 0 READ_MEDIA_IMAGES granted, bit 1 READ_MEDIA_VISUAL_USER_SELECTED granted (API 34+),
     * bit 2 rationale should be shown, bit 3 ACCESS_MEDIA_LOCATION granted. Raw facts only.
     */
    fun galleryAccessFacts(): Int {
        var bits = 0
        if (granted(Manifest.permission.READ_MEDIA_IMAGES)) bits = bits or 1
        if (Build.VERSION.SDK_INT >= 34 && granted(Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED)) bits = bits or 2
        if (shouldShowRequestPermissionRationale(Manifest.permission.READ_MEDIA_IMAGES)) bits = bits or 4
        if (granted(Manifest.permission.ACCESS_MEDIA_LOCATION)) bits = bits or 8
        return bits
    }

    private fun granted(permission: String) = checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    /**
     * Rust: `requestGalleryAccess() -> void`, JNI signature `()V`. Opens the system photo permission
     * dialog; the result arrives in [onRequestPermissionsResult].
     */
    fun requestGalleryAccess() = runOnUiThread {
        try {
            val permissions = if (Build.VERSION.SDK_INT >= 34) {
                arrayOf(Manifest.permission.READ_MEDIA_IMAGES, Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED)
            } else {
                arrayOf(Manifest.permission.READ_MEDIA_IMAGES)
            }
            requestPermissions(permissions, REQUEST_GALLERY)
        } catch (e: RuntimeException) {
            Log.e(TAG, "cannot request photo access: ${e.javaClass.simpleName}")
            reportGalleryAccess()
        }
    }

    /**
     * Rust: `requestLocationAccess() -> void`, JNI signature `()V`. Asks the system only when
     * ACCESS_MEDIA_LOCATION is missing; otherwise reports the facts at once.
     */
    fun requestLocationAccess() = runOnUiThread {
        try {
            if (granted(Manifest.permission.ACCESS_MEDIA_LOCATION)) {
                reportGalleryAccess()
            } else {
                requestPermissions(arrayOf(Manifest.permission.ACCESS_MEDIA_LOCATION), REQUEST_LOCATION)
            }
        } catch (e: RuntimeException) {
            Log.e(TAG, "cannot request location access: ${e.javaClass.simpleName}")
            reportGalleryAccess()
        }
    }

    /**
     * Rust: `readPlacePack(address: String, limit: Int) -> byte[]` (`place_pack_fetch` in platform/android.rs),
     * JNI signature `(Ljava/lang/String;I)[B`. Downloads one public place file over HTTPS and blocks until done,
     * so only the Rust package worker calls it. Always returns a frame: one status byte (`PLACE_*`), 32 bytes
     * SHA-256 of the data, then the data. Rust compares the checksum; a failure has no data.
     */
    fun readPlacePack(address: String, limit: Int): ByteArray {
        if (limit !in 1..12 * 1024 * 1024) return placeFailure(PLACE_REJECTED)
        return try {
            val connection = java.net.URI(address).toURL().openConnection() as? javax.net.ssl.HttpsURLConnection
                ?: return placeFailure(PLACE_REJECTED)
            placeConnection = connection
            try {
                // A cancel before the assignment above found no connection to cut.
                if (!placeProgress(0)) return placeFailure(PLACE_CANCELLED)
                readPlaceResponse(connection, limit)
            } finally {
                placeConnection = null
                connection.disconnect()
            }
        } catch (e: Exception) {
            // Cutting the connection on purpose is no error. False also means out of time, which Rust tells
            // apart by itself and reports.
            if (!placeProgress(0)) return placeFailure(PLACE_CANCELLED)
            Log.e(TAG, "cannot download place pack: ${e.javaClass.simpleName}")
            placeFailure(if (e is IOException) PLACE_TRANSPORT else PLACE_REJECTED)
        }
    }

    /**
     * Rust: `cancelPlacePack() -> void`, JNI signature `()V`. Cuts the running download so that a blocked read
     * ends. On its own thread: closing a TLS connection may write to the network, which the UI thread must not.
     */
    fun cancelPlacePack() {
        val connection = placeConnection ?: return
        Thread({
            try {
                connection.disconnect()
            } catch (e: Exception) {
                Log.w(TAG, "cannot cancel place download: ${e.javaClass.simpleName}")
            }
        }, "place-cancel").start()
    }

    /** The response as a frame, see [readPlacePack]. */
    private fun readPlaceResponse(connection: javax.net.ssl.HttpsURLConnection, limit: Int): ByteArray {
        connection.instanceFollowRedirects = false
        connection.connectTimeout = 15_000
        connection.readTimeout = 20_000
        val code = connection.responseCode
        if (!placeProgress(0)) return placeFailure(PLACE_CANCELLED)
        when {
            code == 429 -> return placeFailure(PLACE_RATE_LIMITED)
            code in 500..599 -> return placeFailure(PLACE_TRANSPORT)
            code != 200 || connection.contentLengthLong > limit -> return placeFailure(PLACE_REJECTED)
        }
        val output = java.io.ByteArrayOutputStream()
        output.write(ByteArray(PLACE_HEADER)) // status and checksum, filled in at the end
        connection.inputStream.use { stream ->
            val buffer = ByteArray(16 * 1024)
            while (true) {
                val size = stream.read(buffer)
                if (size < 0) break
                if (size > limit - (output.size() - PLACE_HEADER)) return placeFailure(PLACE_REJECTED)
                output.write(buffer, 0, size)
                if (!placeProgress(output.size() - PLACE_HEADER)) return placeFailure(PLACE_CANCELLED)
            }
        }
        val frame = output.toByteArray()
        val digest = java.security.MessageDigest.getInstance("SHA-256")
        digest.update(frame, PLACE_HEADER, frame.size - PLACE_HEADER)
        digest.digest().copyInto(frame, 1)
        frame[0] = PLACE_OK
        return frame
    }

    private fun placeFailure(status: Byte): ByteArray = ByteArray(PLACE_HEADER).also { it[0] = status }

    /** [nativePlaceProgress] with the same guard as [native]; false ends the download. */
    private fun placeProgress(received: Int): Boolean =
        try {
            nativePlaceProgress(received.toLong())
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
            false
        }

    /** Rust: `openAppSettings() -> void`, JNI signature `()V`. Opens this app's system settings page. */
    fun openAppSettings() = runOnUiThread {
        try {
            val settings = Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(Uri.fromParts("package", packageName, null))
            startActivity(settings)
        } catch (e: RuntimeException) {
            Log.e(TAG, "cannot open app settings: ${e.javaClass.simpleName}")
        }
    }

    /**
     * Rust: `scanGallery(token: Long, withLocation: Boolean, sinceMs: Long, maxPhotos: Int) -> void`, JNI
     * signature `(JZJI[J[J)V`. The token comes back with the terminal result ([nativeGalleryScanDone]).
     * Returns at once; the scan runs on the scanner's executors and reports through the natives.
     * GPS is read only if Rust passes `withLocation` and the OS granted ACCESS_MEDIA_LOCATION.
     */
    fun scanGallery(token: Long, withLocation: Boolean, sinceMs: Long, maxPhotos: Int,
                    knownIds: LongArray, knownStamps: LongArray) =
        scanner.scan(token, sinceMs, maxPhotos, withLocation, knownIds, knownStamps, gallerySink)

    /**
     * Rust: `analyseOlder(token: Long, withLocation: Boolean, sinceMs: Long, maxPhotos: Int, ids: long[],
     * stamps: long[]) -> void`, JNI signature `(JZJI[J[J)V`. Analyses the photos outside the window in the
     * background, except the known ones. Returns at once.
     */
    fun analyseOlder(token: Long, withLocation: Boolean, sinceMs: Long, maxPhotos: Int,
                     knownIds: LongArray, knownStamps: LongArray) =
        scanner.analyseOlder(token, sinceMs, maxPhotos, withLocation, knownIds, knownStamps, gallerySink)

    /** Rust: `galleryVersion() -> String?`, JNI signature `()Ljava/lang/String;`. */
    fun galleryVersion(): String? = try {
        MediaStore.getVersion(this, MediaStore.VOLUME_EXTERNAL_PRIMARY)
    } catch (_: RuntimeException) {
        null
    }

    /**
     * Rust: `readLocations(token: Long, sinceMs: Long, maxPhotos: Int, allPhotos: Boolean, ids: long[],
     * stamps: long[]) -> void`, JNI signature `(JJIZ[J[J)V`. The IDs have a stored location answer. With
     * `allPhotos` the window is ignored. Returns at once.
     */
    fun readLocations(token: Long, sinceMs: Long, maxPhotos: Int, allPhotos: Boolean,
                      knownIds: LongArray, knownStamps: LongArray) =
        scanner.readLocations(token, sinceMs, maxPhotos, allPhotos, knownIds, knownStamps, gallerySink)

    /** Rust: `prepareThumbnails(ids: long[], withLocation: Boolean) -> void`, JNI signature `([JZ)V`. Returns at once. */
    fun prepareThumbnails(ids: LongArray, withLocation: Boolean) =
        scanner.prepareThumbnails(ids.copyOf(), withLocation, gallerySink)

    /**
     * Rust: `loadLargeImages(token: long, ids: long[], edge: int) -> void`, JNI signature `(J[JI)V`.
     * Replaces an earlier load and returns at once; each photo answers through [nativeLargeImage].
     */
    fun loadLargeImages(token: Long, ids: LongArray, edge: Int) =
        largeHolder.value.load(token, ids.copyOf(), edge)

    /** Rust: `cancelLargeImages() -> void`, JNI signature `()V`. */
    fun cancelLargeImages() {
        if (largeHolder.isInitialized()) largeHolder.value.cancel()
    }

    /**
     * Rust: `openPhotos(ids: long[]) -> void`, JNI signature `([J)V`. Builds content URIs from the numeric
     * ids (at most [MAX_OPEN_PHOTOS]) and answers through the pick copy path: [nativePickCopying], then
     * [nativeImagesPicked]. Returns at once; copying runs on [io].
     */
    fun openPhotos(ids: LongArray) {
        val wanted = ids.asSequence().filter { it >= 0 }.take(MAX_OPEN_PHOTOS).toList()
        runOnIo({ native { nativePickFailed() } }) {
            scanner.hold()
            try {
                native { nativePickCopying() }
                val uris = wanted.map { ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, it) }
                val copied = copyToCache(uris)
                native { nativeImagesPicked(copied.paths.toTypedArray(), copied.failed) }
            } catch (e: RuntimeException) {
                Log.e(TAG, "cannot open gallery photos: ${e.javaClass.simpleName}")
                native { nativePickFailed() }
            } finally {
                scanner.release()
            }
        }
    }

    /**
     * Rust: `cancelGalleryScan() -> void`, JNI signature `()V`. Cancels all scanner work and deletes
     * `cacheDir/suggest` on the scanner's coordinator thread (canonical-path checked there).
     */
    fun cancelGalleryScan() = scanner.cancelAndClear()

    /** Rust: `localUtcOffsetMin() -> int`, JNI signature `()I`. Device offset from UTC in minutes now. */
    fun localUtcOffsetMin(): Int = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 60_000

    // Kotlin -> Rust (registered by Rust via RegisterNatives)

    /** Rust: `native_saved` in platform/android.rs, JNI signature `(Z)V`. `ok` = the gallery row is complete. */
    private external fun nativeSaved(ok: Boolean)

    /** Rust: `native_shared` in platform/android.rs, JNI signature `(Z)V`. `ok` = the chooser was opened. */
    private external fun nativeShared(ok: Boolean)

    /**
     * Rust: `native_images_picked` in platform/android.rs, JNI signature `([Ljava/lang/String;I)V`.
     * Absolute paths of the cache copies; an empty array means the user cancelled.
     */
    private external fun nativeImagesPicked(paths: Array<String>, failed: Int)

    /** Rust: `native_pick_copying` in platform/android.rs, JNI signature `()V`. The user picked images. */
    private external fun nativePickCopying()

    /** Rust: `native_pick_failed` in platform/android.rs, JNI signature `()V`. */
    private external fun nativePickFailed()

    /** Rust: `native_back_pressed` in platform/android.rs, JNI signature `()V`. */
    private external fun nativeBackPressed()

    /** Rust: `native_gallery_access`, JNI signature `(I)V`. Reports the [galleryAccessFacts] bits. */
    private external fun nativeGalleryAccess(facts: Int)

    /** Rust: `native_gallery_batch`. Sends a GalleryScanner batch. */
    private external fun nativeGalleryBatch(kind: Int, data: LongArray, strings: Array<String>, dir: String)

    /** Rust: `native_gallery_progress`, JNI signature `(JII)V`. Progress of the scan pass `token`. */
    private external fun nativeGalleryProgress(token: Long, done: Int, total: Int)

    /** Rust: `native_gallery_scan_done`, JNI signature `(JZ)V`. Terminal result of the scan pass `token`. */
    private external fun nativeGalleryScanDone(token: Long, complete: Boolean)

    /**
     * Rust: `native_large_image` in platform/android.rs, JNI signature `(JJII[B)V`. RGBA pixels of one
     * photo of the large preview; null if it cannot be read.
     */
    private external fun nativeLargeImage(token: Long, id: Long, width: Int, height: Int, pixels: ByteArray?)

    /**
     * Rust: `native_analyse` in platform/android.rs, JNI signature `([BII)[J`. Blocks the calling scan
     * worker and returns `[faces, largest face area in millionths, nature, mountain, beach, city,
     * water, forest, animal, food, sunset]`, the nine scene scores in millionths; unknown values are
     * -1, the scene scores all at once.
     */
    private external fun nativeAnalyse(pixels: ByteArray, width: Int, height: Int): LongArray?

    /**
     * Rust: `native_colors`, JNI signature `([BII)[J`. Runs synchronously on the calling scanner worker and
     * returns mean saturation, saturated share and the 12 hue shares in millionths.
     */
    private external fun nativeColors(pixels: ByteArray, width: Int, height: Int): LongArray?

    /**
     * Rust: `native_front_camera`, JNI signature `([BI)I`. Runs synchronously on the calling scanner worker;
     * [head] holds the first [length] bytes of a photo file. Returns 0 if unknown, 1 for another camera and
     * 2 for the front camera.
     */
    private external fun nativeFrontCamera(head: ByteArray, length: Int): Int

    /** Rust: `native_large_runs`, JNI signature `()J`. Calls of the large scene model so far. */
    private external fun nativeLargeRuns(): Long

    /**
     * Rust: `native_place_progress`, JNI signature `(J)Z`. Runs synchronously on the package worker inside
     * [readPlacePack]; false means stop: cancelled, out of time or failed.
     */
    private external fun nativePlaceProgress(received: Long): Boolean

    /**
     * Runs [task] on [io]. After [onDestroy] the executor rejects work; [onRejected] then reports the
     * failure so the Rust side does not wait forever (and the JNI/UI thread does not throw).
     */
    private fun runOnIo(onRejected: () -> Unit, task: () -> Unit) {
        try {
            io.execute(task)
        } catch (e: RejectedExecutionException) {
            Log.w(TAG, "activity is shutting down, dropping the request", e)
            onRejected()
        }
    }

    /** Natives exist only after android_main registered them; before that the call must not crash. */
    private inline fun native(call: () -> Unit) =
        try {
            call()
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
        }

    /** [nativeAnalyse] with the same guard as [native]; null if the natives are not registered. */
    private fun analyseNatively(pixels: ByteArray, width: Int, height: Int): LongArray? =
        try {
            nativeAnalyse(pixels, width, height)
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
            null
        }

    /** [nativeColors] with the same guard as [native]; null if the natives are not registered. */
    private fun colorsNatively(pixels: ByteArray, width: Int, height: Int): LongArray? =
        try {
            nativeColors(pixels, width, height)
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
            null
        }

    /** [nativeFrontCamera] with the same guard; 0 (unknown) if the natives are not registered. */
    private fun frontCameraNatively(head: ByteArray, length: Int): Int =
        try {
            nativeFrontCamera(head, length)
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
            0
        }

    /** [nativeLargeRuns] with the same guard; 0 if the natives are not registered. */
    private fun largeRunsNatively(): Long =
        try {
            nativeLargeRuns()
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "native side not ready", e)
            0L
        }
    // endregion

    @Suppress("OVERRIDE_DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != REQUEST_PICK) {
            @Suppress("DEPRECATION")
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        val uris = if (resultCode == RESULT_OK && data != null) collectUris(data) else emptyList()
        if (uris.isEmpty()) {
            // Cancelled: leave the cache alone and report an empty list.
            native { nativeImagesPicked(emptyArray(), 0) }
            return
        }
        // Lets Rust show the loading overlay if copying takes long; the picker itself shows none.
        native { nativePickCopying() }
        runOnIo({ native { nativePickFailed() } }) {
            val copied = copyToCache(uris)
            native { nativeImagesPicked(copied.paths.toTypedArray(), copied.failed) }
        }
    }

    /** Multi-select results come in `clipData`, a single pick may arrive in `data` only. */
    private fun collectUris(data: Intent): List<Uri> {
        val clip = data.clipData
        val fromClip = if (clip == null) emptyList() else (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
        return fromClip.ifEmpty { listOfNotNull(data.data) }
    }

    private data class Copied(val paths: List<String>, val failed: Int)

    /**
     * Appends each new URI to `cacheDir/picked/img-<n>` (app-private, never named after the URI) and
     * returns the paths of the copies that succeeded. URIs already in [selection] are skipped (neither
     * copied nor failed), so a repeated pick does not duplicate an image the app still holds. Existing
     * copies are never deleted here; [forgetPicked] does that. Runs on [io].
     */
    private fun copyToCache(uris: List<Uri>): Copied {
        val dir = File(cacheDir, "picked")
        if (!dir.isDirectory && !dir.mkdirs()) {
            Log.e(TAG, "cannot create cache dir")
            return Copied(emptyList(), uris.size)
        }
        val paths = ArrayList<String>()
        var failed = 0
        var skipped = 0
        for (uri in uris) {
            val key = uri.toString()
            if (selection.containsKey(key)) {
                skipped++
                continue
            }
            val index = nextImage++
            val target = File(dir, "img-$index")
            val temp = File(dir, "img-$index.tmp")
            try {
                val mime = contentResolver.getType(uri)
                if (mime == "image/jpeg" || mime == "image/png") {
                    val input = contentResolver.openInputStream(uri) ?: throw IOException("no stream")
                    input.use { source -> target.outputStream().use { source.copyTo(it) } }
                    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                    BitmapFactory.decodeFile(target.absolutePath, bounds)
                    if (bounds.outWidth > 0 && bounds.outHeight > 0 && fitScale(bounds.outWidth, bounds.outHeight) < 1.0) {
                        transcode(ImageDecoder.createSource(target), temp, index)
                        if (!target.delete() || !temp.renameTo(target)) throw IOException("cannot replace cache image")
                    }
                } else {
                    transcode(ImageDecoder.createSource(contentResolver, uri), target, index)
                    Log.i(TAG, "transcoded image $index")
                }
                selection[key] = target
                paths.add(target.absolutePath)
            } catch (e: Exception) {
                Log.e(TAG, "image $index failed: ${e.javaClass.simpleName}")
                failed++
                target.delete()
                temp.delete()
            } catch (e: OutOfMemoryError) {
                Log.e(TAG, "image $index needs too much memory")
                failed++
                target.delete()
                temp.delete()
            }
        }
        if (skipped > 0) Log.i(TAG, "skipped $skipped images that are already selected")
        return Copied(paths, failed)
    }

    /** Decode on [io] and write an upright sRGB image that Rust can read. */
    private fun transcode(source: ImageDecoder.Source, target: File, index: Int) {
        var retryScale = 1.0
        var bitmap: Bitmap? = null
        for (attempt in 0..MAX_DECODE_RETRIES) {
            try {
                bitmap = decodeForTranscode(source, retryScale, index)
                break
            } catch (e: IOException) {
                // ImageDecoder can wrap native allocation failures in IOException rather than OOM.
                if (attempt == MAX_DECODE_RETRIES || e.message?.contains("out of memory", ignoreCase = true) != true) throw e
            } catch (e: OutOfMemoryError) {
                if (attempt == MAX_DECODE_RETRIES) throw e
            }
            retryScale *= 0.5
            Log.w(TAG, "image $index decode ran out of memory; retrying at scale $retryScale")
        }
        val decoded = bitmap ?: throw IOException("image decode failed")
        try {
            val format = if (decoded.hasAlpha()) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG
            target.outputStream().use {
                if (!decoded.compress(format, JPEG_QUALITY, it)) throw IOException("image compression failed")
            }
        } finally {
            decoded.recycle()
        }
    }

    private fun decodeForTranscode(source: ImageDecoder.Source, retryScale: Double, index: Int): Bitmap {
        var downscaled = false
        val bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
            val scale = fitScale(info.size.width, info.size.height) * retryScale
            if (scale < 1.0) {
                val width = floor(info.size.width * scale).toInt().coerceAtLeast(1)
                val height = floor(info.size.height * scale).toInt().coerceAtLeast(1)
                decoder.setTargetSize(width, height)
                downscaled = true
            }
        }
        if (downscaled) Log.i(TAG, "downscaled image $index to ${bitmap.width}x${bitmap.height}")
        return bitmap
    }

    private fun fitScale(width: Int, height: Int): Double {
        val pixels = width.toLong() * height.toLong()
        return min(1.0, min(sqrt(MAX_PIXELS.toDouble() / pixels), min(MAX_EDGE.toDouble() / width, MAX_EDGE.toDouble() / height)))
    }

    private companion object {
        const val TAG = "dimuli"
        const val REQUEST_PICK = 1
        const val REQUEST_GALLERY = 2
        const val REQUEST_LOCATION = 3
        /** D-25: four analysis workers. */
        const val SCAN_WORKERS = 4
        /** Matches the suggestion size; more ids from Rust are ignored. */
        const val MAX_OPEN_PHOTOS = 36
        /** The only names [forgetPicked] may delete, like ShareProvider.isShareName for the share files. */
        val PICKED_NAME = Regex("img-\\d+")
        const val KEY_COLLAGE_OPEN = "dimuli.collage_open"
        /** Mirrors DECODE_MAX_PIXELS in collage-core/src/decode.rs. */
        const val MAX_PIXELS = 64_000_000L
        /** Mirrors DECODE_MAX_EDGE in collage-core/src/decode.rs. */
        const val MAX_EDGE = 16_384
        const val JPEG_QUALITY = 95
        const val MAX_DECODE_RETRIES = 3
        /** Status byte of a [readPlacePack] frame; mirrors parse_frame in place_packages/transfer.rs. */
        const val PLACE_OK: Byte = 0
        const val PLACE_CANCELLED: Byte = 1
        const val PLACE_REJECTED: Byte = 2
        const val PLACE_TRANSPORT: Byte = 3
        const val PLACE_RATE_LIMITED: Byte = 4
        /** Status byte and SHA-256 in front of the data. */
        const val PLACE_HEADER = 33
    }
}
