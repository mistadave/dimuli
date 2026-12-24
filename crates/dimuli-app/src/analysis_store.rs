//! Versioned, bounded gallery results and a single persistence worker.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use collage_core::suggest::{ColorStats, FaceInfo, GeoPoint, HUE_BINS, SceneInfo};

use crate::analysis_cache::{AnalysisEntry, LocationEntry, fnv1a64};
use crate::atomic_file::{remove_temp, remove_with_temp, write_atomic_if};
use crate::gallery::MAX_GALLERY_PHOTOS;
use crate::recognition::{MANIFEST, RECOGNITION_VERSION};

const ANALYSIS_FILE: &str = "analysis.bin";
const LOCATION_FILE: &str = "locations.bin";
/// Version 2 stores nine scene scores instead of one.
const ANALYSIS_FORMAT_VERSION: u32 = 2;
/// Independent of the analysis, so that stored places survive a change of the analysis format.
const LOCATION_FORMAT_VERSION: u32 = 1;
/// Analyses cover the whole gallery: as many as the app holds (about 12.5 MB).
const MAX_ANALYSIS_RECORDS: usize = MAX_GALLERY_PHOTOS;
/// Places cover the whole gallery: as many as the app holds, so none is read again on every start
/// (about 4.5 MB).
const MAX_LOCATION_RECORDS: usize = MAX_GALLERY_PHOTOS;
const CHECKSUM_BYTES: usize = 8;
const ANALYSIS_HEADER: usize = 28;
const LOCATION_HEADER: usize = 20;
const ANALYSIS_RECORD: usize = 33 + 4 * (SceneInfo::COUNT + 2 + HUE_BINS);
const LOCATION_RECORD: usize = 45;
const MAX_ANALYSIS_BYTES: usize =
    ANALYSIS_HEADER + MAX_ANALYSIS_RECORDS * ANALYSIS_RECORD + CHECKSUM_BYTES;
const MAX_LOCATION_BYTES: usize =
    LOCATION_HEADER + MAX_LOCATION_RECORDS * LOCATION_RECORD + CHECKSUM_BYTES;

const FACES: u16 = 1;
const SCENE: u16 = 2;
const COLORS: u16 = 4;
const COLORS_FAILED: u16 = 8;
const CAMERA_KNOWN: u16 = 16;
const CAMERA_FRONT: u16 = 32;
const EXIF_OFFSET: u16 = 64;
const ANALYSED: u16 = 128;
/// Added without a new format version: older files never set it and stay readable.
const UNREADABLE: u16 = 256;
const GPS: u8 = 1;
const ALTITUDE: u8 = 2;

/// Identifies what produced stored results: the model files and [`RECOGNITION_VERSION`]. A change of either
/// makes them invalid.
pub(crate) fn model_key() -> u64 {
    key_of(MANIFEST, RECOGNITION_VERSION)
}

/// FNV-1a over the manifest text and the version.
fn key_of(manifest: &str, version: u32) -> u64 {
    let mut bytes = manifest.as_bytes().to_vec();
    bytes.extend_from_slice(&version.to_le_bytes());
    fnv1a64(&bytes)
}

#[derive(Debug, Clone)]
pub(crate) struct AnalysisSnapshot {
    pub(crate) model_key: u64,
    pub(crate) gallery_version: String,
    pub(crate) entries: BTreeMap<u64, AnalysisEntry>,
}

#[derive(Debug, Clone)]
pub(crate) struct LocationSnapshot {
    pub(crate) gallery_version: String,
    pub(crate) entries: BTreeMap<u64, LocationEntry>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum StoreEvent {
    Loaded {
        analysis: BTreeMap<u64, AnalysisEntry>,
        locations: BTreeMap<u64, LocationEntry>,
        ms: u128,
    },
    Saved {
        locations: bool,
        count: usize,
    },
    SaveFailed {
        locations: bool,
    },
    Deleted {
        locations: bool,
    },
    DeleteFailed {
        locations: bool,
    },
    Failed,
}

type DecodeResult<T> = Result<T, &'static str>;

/// A cursor that rejects short fields without unchecked indexing.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> DecodeResult<[u8; N]> {
        let (value, rest) = self.bytes.split_first_chunk::<N>().ok_or("short field")?;
        self.bytes = rest;
        Ok(*value)
    }

    fn u8(&mut self) -> DecodeResult<u8> {
        Ok(u8::from_le_bytes(self.take()?))
    }
    fn u16(&mut self) -> DecodeResult<u16> {
        Ok(u16::from_le_bytes(self.take()?))
    }
    fn i16(&mut self) -> DecodeResult<i16> {
        Ok(i16::from_le_bytes(self.take()?))
    }
    fn u32(&mut self) -> DecodeResult<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> DecodeResult<u64> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    fn i64(&mut self) -> DecodeResult<i64> {
        Ok(i64::from_le_bytes(self.take()?))
    }
    fn f32(&mut self) -> DecodeResult<f32> {
        Ok(f32::from_le_bytes(self.take()?))
    }
    fn f64(&mut self) -> DecodeResult<f64> {
        Ok(f64::from_le_bytes(self.take()?))
    }
}

fn start_header(
    magic: &[u8; 4],
    format_version: u32,
    model_key: Option<u64>,
    version: &str,
    count: usize,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&format_version.to_le_bytes());
    if let Some(key) = model_key {
        bytes.extend_from_slice(&key.to_le_bytes());
    }
    bytes.extend_from_slice(&fnv1a64(version.as_bytes()).to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(count).unwrap_or_default().to_le_bytes());
    bytes
}

fn finish_checksum(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.extend_from_slice(&fnv1a64(&bytes).to_le_bytes());
    bytes
}

fn write_key(bytes: &mut Vec<u8>, id: u64, stamp: i64, size: (u32, u32)) {
    bytes.extend_from_slice(&id.to_le_bytes());
    bytes.extend_from_slice(&stamp.to_le_bytes());
    bytes.extend_from_slice(&size.0.to_le_bytes());
    bytes.extend_from_slice(&size.1.to_le_bytes());
}

fn newest<T>(
    entries: &BTreeMap<u64, T>,
    limit: usize,
    stamp: impl Fn(&T) -> i64,
) -> Vec<(&u64, &T)> {
    let mut records: Vec<_> = entries.iter().collect();
    records.sort_unstable_by_key(|(id, entry)| std::cmp::Reverse((stamp(entry), **id)));
    records.truncate(limit);
    records
}

fn encode_analysis(snapshot: &AnalysisSnapshot) -> Vec<u8> {
    let records = newest(&snapshot.entries, MAX_ANALYSIS_RECORDS, |entry| entry.stamp);
    let mut bytes = start_header(
        b"DMLA",
        ANALYSIS_FORMAT_VERSION,
        Some(snapshot.model_key),
        &snapshot.gallery_version,
        records.len(),
    );
    for (&id, entry) in records {
        write_key(&mut bytes, id, entry.stamp, entry.size);
        let mut flags = 0;
        if entry.faces.is_some() {
            flags |= FACES;
        }
        if entry.scene.is_some() {
            flags |= SCENE;
        }
        if entry.colors.is_some() {
            flags |= COLORS;
        }
        if entry.colors_failed {
            flags |= COLORS_FAILED;
        }
        if let Some(front) = entry.front_camera {
            flags |= CAMERA_KNOWN;
            if front {
                flags |= CAMERA_FRONT;
            }
        }
        if entry.exif_offset_min.is_some() {
            flags |= EXIF_OFFSET;
        }
        if entry.analysed {
            flags |= ANALYSED;
        }
        if entry.unreadable {
            flags |= UNREADABLE;
        }
        bytes.extend_from_slice(&flags.to_le_bytes());
        bytes.push(entry.faces.map_or(0, |faces| faces.count));
        bytes.extend_from_slice(&entry.exif_offset_min.unwrap_or_default().to_le_bytes());
        bytes.extend_from_slice(
            &entry
                .faces
                .map_or(0.0, |faces| faces.largest_area)
                .to_le_bytes(),
        );
        for score in entry
            .scene
            .map_or([0.0; SceneInfo::COUNT], SceneInfo::scores)
        {
            bytes.extend_from_slice(&score.to_le_bytes());
        }
        let colors = entry.colors.unwrap_or(ColorStats {
            mean_saturation: 0.0,
            saturated_share: 0.0,
            hue_share: [0.0; HUE_BINS],
        });
        for value in [colors.mean_saturation, colors.saturated_share]
            .into_iter()
            .chain(colors.hue_share)
        {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    finish_checksum(bytes)
}

fn encode_locations(snapshot: &LocationSnapshot) -> Vec<u8> {
    let records = newest(&snapshot.entries, MAX_LOCATION_RECORDS, |entry| entry.stamp);
    let mut bytes = start_header(
        b"DMLL",
        LOCATION_FORMAT_VERSION,
        None,
        &snapshot.gallery_version,
        records.len(),
    );
    for (&id, entry) in records {
        write_key(&mut bytes, id, entry.stamp, entry.size);
        let flags = if entry.gps.is_some() { GPS } else { 0 }
            | if entry.altitude_m.is_some() {
                ALTITUDE
            } else {
                0
            };
        bytes.push(flags);
        let point = entry.gps.unwrap_or(GeoPoint { lat: 0.0, lon: 0.0 });
        bytes.extend_from_slice(&point.lat.to_le_bytes());
        bytes.extend_from_slice(&point.lon.to_le_bytes());
        bytes.extend_from_slice(&entry.altitude_m.unwrap_or_default().to_le_bytes());
    }
    finish_checksum(bytes)
}

fn read_header<'a>(
    bytes: &'a [u8],
    magic: &[u8; 4],
    format_version: u32,
    model_key: Option<u64>,
    version: &str,
    record_bytes: usize,
    max_records: usize,
) -> DecodeResult<(Reader<'a>, usize)> {
    let (body, checksum) = bytes
        .split_last_chunk::<CHECKSUM_BYTES>()
        .ok_or("missing checksum")?;
    let mut reader = Reader { bytes: body };
    if reader.take::<4>()? != *magic || reader.u32()? != format_version {
        return Err("unknown format");
    }
    if let Some(key) = model_key
        && reader.u64()? != key
    {
        return Err("model changed");
    }
    if reader.u64()? != fnv1a64(version.as_bytes()) {
        return Err("gallery changed");
    }
    let count = usize::try_from(reader.u32()?).map_err(|_| "invalid record count")?;
    if count > max_records || count.checked_mul(record_bytes) != Some(reader.bytes.len()) {
        return Err("invalid file size");
    }
    if fnv1a64(body) != u64::from_le_bytes(*checksum) {
        return Err("checksum mismatch");
    }
    Ok((reader, count))
}

fn read_key(reader: &mut Reader<'_>) -> DecodeResult<(u64, i64, (u32, u32))> {
    let id = reader.u64()?;
    let stamp = reader.i64()?;
    let size = (reader.u32()?, reader.u32()?);
    if id == 0 || size.0 == 0 || size.1 == 0 {
        return Err("invalid photo key");
    }
    Ok((id, stamp, size))
}

fn share(reader: &mut Reader<'_>) -> DecodeResult<f32> {
    let value = reader.f32()?;
    if !(0.0..=1.0).contains(&value) {
        return Err("invalid analysis value");
    }
    Ok(value)
}

fn read_analysis_entry(
    reader: &mut Reader<'_>,
    stamp: i64,
    size: (u32, u32),
) -> DecodeResult<AnalysisEntry> {
    let flags = reader.u16()?;
    if flags & !0x1ff != 0
        || flags & COLORS != 0 && flags & COLORS_FAILED != 0
        || flags & CAMERA_FRONT != 0 && flags & CAMERA_KNOWN == 0
    {
        return Err("invalid analysis flags");
    }
    let count = reader.u8()?;
    let offset = reader.i16()?;
    if !(-1080..=1080).contains(&offset) {
        return Err("invalid offset");
    }
    let area = share(reader)?;
    let mut scores = [0.0; SceneInfo::COUNT];
    for score in &mut scores {
        *score = share(reader)?;
    }
    let mean_saturation = share(reader)?;
    let saturated_share = share(reader)?;
    let mut hue_share = [0.0; HUE_BINS];
    for value in &mut hue_share {
        *value = share(reader)?;
    }
    Ok(AnalysisEntry {
        stamp,
        size,
        faces: (flags & FACES != 0).then_some(FaceInfo {
            count,
            largest_area: area,
        }),
        scene: SceneInfo::from_scores(scores).filter(|_| flags & SCENE != 0),
        colors: (flags & COLORS != 0).then_some(ColorStats {
            mean_saturation,
            saturated_share,
            hue_share,
        }),
        colors_failed: flags & COLORS_FAILED != 0,
        front_camera: (flags & CAMERA_KNOWN != 0).then_some(flags & CAMERA_FRONT != 0),
        exif_offset_min: (flags & EXIF_OFFSET != 0).then_some(offset),
        analysed: flags & ANALYSED != 0,
        unreadable: flags & UNREADABLE != 0,
    })
}

fn decode_analysis(
    bytes: &[u8],
    model_key: u64,
    gallery_version: &str,
) -> DecodeResult<BTreeMap<u64, AnalysisEntry>> {
    let (mut reader, count) = read_header(
        bytes,
        b"DMLA",
        ANALYSIS_FORMAT_VERSION,
        Some(model_key),
        gallery_version,
        ANALYSIS_RECORD,
        MAX_ANALYSIS_RECORDS,
    )?;
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        let (id, stamp, size) = read_key(&mut reader)?;
        let entry = read_analysis_entry(&mut reader, stamp, size)?;
        if entries.insert(id, entry).is_some() {
            return Err("duplicate photo key");
        }
    }
    Ok(entries)
}

fn decode_locations(
    bytes: &[u8],
    gallery_version: &str,
) -> DecodeResult<BTreeMap<u64, LocationEntry>> {
    let (mut reader, count) = read_header(
        bytes,
        b"DMLL",
        LOCATION_FORMAT_VERSION,
        None,
        gallery_version,
        LOCATION_RECORD,
        MAX_LOCATION_RECORDS,
    )?;
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        let (id, stamp, size) = read_key(&mut reader)?;
        let flags = reader.u8()?;
        let lat = reader.f64()?;
        let lon = reader.f64()?;
        let altitude = reader.f32()?;
        if flags & !(GPS | ALTITUDE) != 0
            || flags & ALTITUDE != 0 && flags & GPS == 0
            || !(-90.0..=90.0).contains(&lat)
            || !(-180.0..=180.0).contains(&lon)
            || !(-500.0..=9000.0).contains(&altitude)
        {
            return Err("invalid location value");
        }
        let entry = LocationEntry {
            stamp,
            size,
            gps: (flags & GPS != 0).then_some(GeoPoint { lat, lon }),
            altitude_m: (flags & ALTITUDE != 0).then_some(altitude),
        };
        if entries.insert(id, entry).is_some() {
            return Err("duplicate photo key");
        }
    }
    Ok(entries)
}

fn read_file<T: Default>(
    dir: &Path,
    name: &str,
    limit: usize,
    decode: impl FnOnce(&[u8]) -> DecodeResult<T>,
) -> T {
    let outcome = (|| {
        let path = dir.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(_) => return Err("cannot read file metadata"),
        };
        if !metadata.is_file() {
            return Err("not a regular file");
        }
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(_) => return Err("cannot open file"),
        };
        if file
            .metadata()
            .map_err(|_| "cannot read file metadata")?
            .len()
            > limit as u64
        {
            return Err("file too large");
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "cannot read file")?;
        if bytes.len() > limit {
            return Err("file too large");
        }
        decode(&bytes)
    })();
    match outcome {
        Ok(entries) => entries,
        Err(reason) => {
            log::warn!("stored analysis discarded: {reason}");
            if let Err(error) = remove_with_temp(dir, name) {
                log::error!("cannot remove discarded store file: {}", error.kind());
            }
            T::default()
        }
    }
}

#[derive(Default)]
struct Generations {
    analysis: AtomicU64,
    locations: AtomicU64,
}

impl Generations {
    fn select(&self, locations: bool) -> &AtomicU64 {
        if locations {
            &self.locations
        } else {
            &self.analysis
        }
    }
}

enum Snapshot {
    Analysis(AnalysisSnapshot),
    Locations(LocationSnapshot),
}

impl Snapshot {
    fn locations(&self) -> bool {
        matches!(self, Self::Locations(_))
    }

    fn encode(&self) -> (Vec<u8>, usize) {
        match self {
            Self::Analysis(snapshot) => (
                encode_analysis(snapshot),
                snapshot.entries.len().min(MAX_ANALYSIS_RECORDS),
            ),
            Self::Locations(snapshot) => (
                encode_locations(snapshot),
                snapshot.entries.len().min(MAX_LOCATION_RECORDS),
            ),
        }
    }
}

struct Save {
    generation: u64,
    snapshot: Snapshot,
}

enum Command {
    Load {
        model_key: u64,
        gallery_version: String,
        analysis_generation: u64,
        location_generation: u64,
    },
    Save(Save),
    Delete {
        locations: bool,
    },
}

pub(crate) struct StoreHandle {
    sender: Option<Sender<Command>>,
    generations: Arc<Generations>,
    worker: Option<JoinHandle<()>>,
}

impl StoreHandle {
    pub(crate) fn spawn(
        dir: PathBuf,
        done: impl Fn(StoreEvent) + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_inner(dir, done, WriteHook::default())
    }

    /// A store whose worker runs `hook` right before publishing a file, to hold writes back in tests.
    #[cfg(test)]
    pub(crate) fn spawn_with_hook(
        dir: PathBuf,
        done: impl Fn(StoreEvent) + Send + 'static,
        hook: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let hook = WriteHook {
            before_rename: Some(Box::new(hook)),
        };
        Self::spawn_inner(dir, done, hook)
    }

    fn spawn_inner(
        dir: PathBuf,
        done: impl Fn(StoreEvent) + Send + 'static,
        hook: WriteHook,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let generations = Arc::new(Generations::default());
        let worker_generations = Arc::clone(&generations);
        let worker = thread::Builder::new().name("store".into()).spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_worker(&dir, &receiver, &worker_generations, &done, &hook);
            }))
            .is_err()
            {
                log::error!("gallery store worker failed");
                done(StoreEvent::Failed);
            }
        })?;
        Ok(Self {
            sender: Some(sender),
            generations,
            worker: Some(worker),
        })
    }

    /// `false` if the worker is gone and no answer will come.
    pub(crate) fn load(&self, model_key: u64, gallery_version: String) -> bool {
        self.send(Command::Load {
            model_key,
            gallery_version,
            analysis_generation: self.generations.analysis.load(Ordering::SeqCst),
            location_generation: self.generations.locations.load(Ordering::SeqCst),
        })
    }

    pub(crate) fn save_analysis(&self, snapshot: AnalysisSnapshot) {
        self.save(Snapshot::Analysis(snapshot));
    }
    pub(crate) fn save_locations(&self, snapshot: LocationSnapshot) {
        self.save(Snapshot::Locations(snapshot));
    }

    fn save(&self, snapshot: Snapshot) {
        let generation = self
            .generations
            .select(snapshot.locations())
            .load(Ordering::SeqCst);
        self.send(Command::Save(Save {
            generation,
            snapshot,
        }));
    }

    pub(crate) fn delete_analysis(&self) {
        self.delete(false);
    }
    pub(crate) fn delete_locations(&self) {
        self.delete(true);
    }

    fn delete(&self, locations: bool) {
        self.generations
            .select(locations)
            .fetch_add(1, Ordering::SeqCst);
        self.send(Command::Delete { locations });
    }

    fn send(&self, command: Command) -> bool {
        let sent = self
            .sender
            .as_ref()
            .is_some_and(|sender| sender.send(command).is_ok());
        if !sent {
            log::error!("gallery store worker unavailable");
        }
        sent
    }
}

impl Drop for StoreHandle {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            log::error!("gallery store worker stopped unexpectedly");
        }
    }
}

#[derive(Default)]
struct WriteHook {
    #[cfg(test)]
    before_rename: Option<Box<dyn Fn() + Send>>,
}

impl WriteHook {
    fn before_rename(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.before_rename {
            hook();
        }
    }
}

fn file_name(locations: bool) -> &'static str {
    if locations {
        LOCATION_FILE
    } else {
        ANALYSIS_FILE
    }
}

/// Coalesce successive saves of either file, without crossing a load or deletion barrier.
fn run_worker(
    dir: &Path,
    receiver: &Receiver<Command>,
    generations: &Generations,
    done: &impl Fn(StoreEvent),
    hook: &WriteHook,
) {
    while let Ok(first) = receiver.recv() {
        let mut analysis = None;
        let mut locations = None;
        for command in std::iter::once(first).chain(receiver.try_iter()) {
            match command {
                Command::Save(save) => {
                    if generations
                        .select(save.snapshot.locations())
                        .load(Ordering::SeqCst)
                        != save.generation
                    {
                        continue;
                    }
                    if save.snapshot.locations() {
                        locations = Some(save);
                    } else {
                        analysis = Some(save);
                    }
                }
                command => {
                    flush_saves(
                        dir,
                        generations,
                        done,
                        hook,
                        analysis.take(),
                        locations.take(),
                    );
                    process_barrier(dir, generations, command, done);
                }
            }
        }
        flush_saves(dir, generations, done, hook, analysis, locations);
    }
}

fn flush_saves(
    dir: &Path,
    generations: &Generations,
    done: &impl Fn(StoreEvent),
    hook: &WriteHook,
    analysis: Option<Save>,
    locations: Option<Save>,
) {
    for save in [analysis, locations].into_iter().flatten() {
        let locations = save.snapshot.locations();
        let generation = generations.select(locations);
        if generation.load(Ordering::SeqCst) != save.generation {
            continue;
        }
        let (bytes, count) = save.snapshot.encode();
        if generation.load(Ordering::SeqCst) != save.generation {
            continue;
        }
        match write_atomic_if(dir, file_name(locations), &bytes, || {
            hook.before_rename();
            generation.load(Ordering::SeqCst) == save.generation
        }) {
            Ok(true) => done(StoreEvent::Saved { locations, count }),
            Ok(false) => {}
            Err(error) => {
                log::error!("cannot save gallery store: {}", error.kind());
                done(StoreEvent::SaveFailed { locations });
            }
        }
    }
}

fn process_barrier(
    dir: &Path,
    generations: &Generations,
    command: Command,
    done: &impl Fn(StoreEvent),
) {
    match command {
        Command::Load {
            model_key,
            gallery_version,
            analysis_generation,
            location_generation,
        } => {
            let start = Instant::now();
            // Left behind if the process died during a write. Only this thread writes, so none is running.
            for name in [ANALYSIS_FILE, LOCATION_FILE] {
                if let Err(error) = remove_temp(dir, name) {
                    log::warn!("cannot remove left over store file: {}", error.kind());
                }
            }
            let mut analysis = if generations.analysis.load(Ordering::SeqCst) == analysis_generation
            {
                read_file(dir, ANALYSIS_FILE, MAX_ANALYSIS_BYTES, |bytes| {
                    decode_analysis(bytes, model_key, &gallery_version)
                })
            } else {
                BTreeMap::new()
            };
            let mut locations =
                if generations.locations.load(Ordering::SeqCst) == location_generation {
                    read_file(dir, LOCATION_FILE, MAX_LOCATION_BYTES, |bytes| {
                        decode_locations(bytes, &gallery_version)
                    })
                } else {
                    BTreeMap::new()
                };
            if generations.analysis.load(Ordering::SeqCst) != analysis_generation {
                analysis.clear();
            }
            if generations.locations.load(Ordering::SeqCst) != location_generation {
                locations.clear();
            }
            done(StoreEvent::Loaded {
                analysis,
                locations,
                ms: start.elapsed().as_millis(),
            });
        }
        Command::Delete { locations } => match remove_with_temp(dir, file_name(locations)) {
            Ok(()) => done(StoreEvent::Deleted { locations }),
            Err(error) => {
                log::error!("cannot delete gallery store: {}", error.kind());
                done(StoreEvent::DeleteFailed { locations });
            }
        },
        Command::Save(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis_cache::AnalysisCache;
    use std::time::Duration;

    const VERSION: &str = "gallery-1";
    const MODEL: u64 = 42;
    const WAIT: Duration = Duration::from_secs(10);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> io::Result<Self> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "dimuli-store-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn analysis_entry(stamp: i64) -> AnalysisEntry {
        AnalysisEntry {
            stamp,
            size: (400, 300),
            faces: Some(FaceInfo {
                count: 3,
                largest_area: 0.2,
            }),
            scene: SceneInfo::from_scores([0.7, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.0, 1.0]),
            colors: Some(ColorStats {
                mean_saturation: 0.3,
                saturated_share: 0.4,
                hue_share: [0.0; HUE_BINS],
            }),
            colors_failed: false,
            front_camera: Some(true),
            exif_offset_min: Some(-60),
            analysed: true,
            unreadable: false,
        }
    }

    fn sample_analysis() -> AnalysisSnapshot {
        AnalysisSnapshot {
            model_key: MODEL,
            gallery_version: VERSION.into(),
            entries: BTreeMap::from([
                (1, analysis_entry(1)),
                (
                    2,
                    AnalysisEntry {
                        faces: None,
                        scene: None,
                        colors: None,
                        colors_failed: false,
                        front_camera: None,
                        exif_offset_min: None,
                        analysed: false,
                        ..analysis_entry(2)
                    },
                ),
                (
                    3,
                    AnalysisEntry {
                        colors: None,
                        colors_failed: true,
                        front_camera: Some(false),
                        faces: Some(FaceInfo {
                            count: 0,
                            largest_area: 0.0,
                        }),
                        ..analysis_entry(3)
                    },
                ),
            ]),
        }
    }

    fn sample_locations() -> LocationSnapshot {
        LocationSnapshot {
            gallery_version: VERSION.into(),
            entries: BTreeMap::from([
                (
                    1,
                    LocationEntry {
                        stamp: 1,
                        size: (400, 300),
                        gps: Some(GeoPoint {
                            lat: 47.3769,
                            lon: 8.5417,
                        }),
                        altitude_m: Some(450.0),
                    },
                ),
                (
                    2,
                    LocationEntry {
                        stamp: 2,
                        size: (400, 300),
                        gps: None,
                        altitude_m: None,
                    },
                ),
                (
                    3,
                    LocationEntry {
                        stamp: 3,
                        size: (400, 300),
                        gps: Some(GeoPoint {
                            lat: 1.0,
                            lon: -1.0,
                        }),
                        altitude_m: None,
                    },
                ),
            ]),
        }
    }

    fn channel_store(dir: &TestDir) -> io::Result<(StoreHandle, Receiver<StoreEvent>)> {
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        Ok((store, rx))
    }

    fn next_matching(rx: &Receiver<StoreEvent>, want: impl Fn(&StoreEvent) -> bool) -> StoreEvent {
        loop {
            let event = rx.recv_timeout(WAIT).unwrap();
            if want(&event) {
                return event;
            }
        }
    }

    fn loaded(
        rx: &Receiver<StoreEvent>,
    ) -> (
        BTreeMap<u64, AnalysisEntry>,
        BTreeMap<u64, LocationEntry>,
        u128,
    ) {
        let StoreEvent::Loaded {
            analysis,
            locations,
            ms,
        } = next_matching(rx, |event| matches!(event, StoreEvent::Loaded { .. }))
        else {
            unreachable!()
        };
        (analysis, locations, ms)
    }

    #[test]
    fn model_key_changes_with_a_model_hash_and_the_version() {
        let key = key_of(MANIFEST, RECOGNITION_VERSION);
        assert_eq!(key, model_key());
        assert_ne!(key, key_of(MANIFEST, RECOGNITION_VERSION + 1));
        let other = MANIFEST.replacen("ebafce4e", "ebafce4f", 1);
        assert_ne!(other, MANIFEST);
        assert_ne!(key, key_of(&other, RECOGNITION_VERSION));
    }

    #[test]
    fn analysis_store_round_trip() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, _) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        drop(store);
        let (store, rx) = channel_store(&dir)?;
        store.load(MODEL, VERSION.into());
        let (analysis, locations, _) = loaded(&rx);
        assert_eq!(analysis, sample_analysis().entries);
        assert_eq!(locations, sample_locations().entries);
        assert_eq!(
            fs::metadata(dir.0.join(ANALYSIS_FILE))?.len() as usize,
            ANALYSIS_HEADER + 3 * ANALYSIS_RECORD + CHECKSUM_BYTES
        );
        assert_eq!(
            fs::metadata(dir.0.join(LOCATION_FILE))?.len() as usize,
            LOCATION_HEADER + 3 * LOCATION_RECORD + CHECKSUM_BYTES
        );
        assert_eq!(ANALYSIS_RECORD, 125);
        for (file, format) in [(ANALYSIS_FILE, 2u32), (LOCATION_FILE, 1)] {
            assert_eq!(
                fs::read(dir.0.join(file))?.get(4..8),
                Some(&format.to_le_bytes()[..])
            );
        }
        Ok(())
    }

    #[test]
    fn analysis_store_keeps_locations_in_their_own_file() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, _) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        drop(store);
        let analysis = fs::read(dir.0.join(ANALYSIS_FILE))?;
        let locations = fs::read(dir.0.join(LOCATION_FILE))?;
        for coordinate in [47.3769f64, 8.5417] {
            assert!(
                !analysis
                    .windows(8)
                    .any(|bytes| bytes == coordinate.to_le_bytes())
            );
            assert!(
                locations
                    .windows(8)
                    .any(|bytes| bytes == coordinate.to_le_bytes())
            );
        }
        Ok(())
    }

    #[test]
    fn analysis_store_leaves_no_temp_file() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, _) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        drop(store);
        assert!(
            !dir.0.join("analysis.bin.tmp").exists() && !dir.0.join("locations.bin.tmp").exists()
        );
        Ok(())
    }

    fn rechecksum(bytes: &mut [u8]) {
        let (body, checksum) = bytes.split_last_chunk_mut::<CHECKSUM_BYTES>().unwrap();
        *checksum = fnv1a64(body).to_le_bytes();
    }

    #[test]
    fn analysis_store_rejects_damage() -> io::Result<()> {
        let analysis = encode_analysis(&sample_analysis());
        let locations = encode_locations(&sample_locations());
        for index in 0..analysis.len() {
            assert!(decode_analysis(&analysis[..index], MODEL, VERSION).is_err());
            let mut damaged = analysis.clone();
            damaged[index] ^= 1;
            assert!(decode_analysis(&damaged, MODEL, VERSION).is_err());
        }
        for index in 0..locations.len() {
            assert!(decode_locations(&locations[..index], VERSION).is_err());
            let mut damaged = locations.clone();
            damaged[index] ^= 1;
            assert!(decode_locations(&damaged, VERSION).is_err());
        }
        for offset in [0, 4, 24] {
            let mut wrong = analysis.clone();
            wrong[offset..offset + 4].fill(0xff);
            rechecksum(&mut wrong);
            assert!(decode_analysis(&wrong, MODEL, VERSION).is_err());
        }
        let dir = TestDir::new()?;
        fs::File::create(dir.0.join(ANALYSIS_FILE))?.set_len(MAX_ANALYSIS_BYTES as u64 + 1)?;
        fs::write(dir.0.join(LOCATION_FILE), b"truncated")?;
        let (store, rx) = channel_store(&dir)?;
        store.load(MODEL, VERSION.into());
        let (analysis, locations, _) = loaded(&rx);
        assert!(analysis.is_empty() && locations.is_empty());
        assert!(!dir.0.join(ANALYSIS_FILE).exists() && !dir.0.join(LOCATION_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_rejects_out_of_range_values() {
        for value in [f32::NAN, 1.5, f32::INFINITY] {
            let mut snapshot = sample_analysis();
            snapshot.entries.get_mut(&1).unwrap().faces = Some(FaceInfo {
                count: 1,
                largest_area: value,
            });
            assert!(decode_analysis(&encode_analysis(&snapshot), MODEL, VERSION).is_err());
        }
        let mut snapshot = sample_locations();
        snapshot.entries.get_mut(&1).unwrap().gps = Some(GeoPoint {
            lat: 91.0,
            lon: 0.0,
        });
        assert!(decode_locations(&encode_locations(&snapshot), VERSION).is_err());
    }

    #[test]
    fn scene_cache_rejects_incomplete_records() -> io::Result<()> {
        // Positions in the file: header, then the second record with key, flags, face count,
        // offset, face area and the scene scores.
        const RECORD: usize = ANALYSIS_HEADER + ANALYSIS_RECORD;
        const FLAGS_AT: usize = RECORD + 24;
        const SCORES_AT: usize = RECORD + 33;
        let valid = encode_analysis(&sample_analysis());
        assert!(decode_analysis(&valid, MODEL, VERSION).is_ok());

        for score in 0..SceneInfo::COUNT {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.001, 1.001] {
                let mut bytes = valid.clone();
                let at = SCORES_AT + 4 * score;
                bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
                rechecksum(&mut bytes);
                assert_eq!(
                    decode_analysis(&bytes, MODEL, VERSION),
                    Err("invalid analysis value"),
                    "{score} {value}"
                );
            }
        }

        // A correct checksum does not excuse a wrong count or length.
        let body = valid.len() - CHECKSUM_BYTES;
        let mut wrong = Vec::new();
        for count in [2u32, 4] {
            let mut bytes = valid.clone();
            bytes[24..28].copy_from_slice(&count.to_le_bytes());
            wrong.push(bytes);
        }
        let mut short = valid.clone();
        short.drain(body - 4..body);
        wrong.push(short);
        let mut long = valid.clone();
        long.splice(body..body, [0; 4]);
        wrong.push(long);
        for mut bytes in wrong {
            rechecksum(&mut bytes);
            assert_eq!(
                decode_analysis(&bytes, MODEL, VERSION),
                Err("invalid file size")
            );
        }

        // A record that claims to be analysed without faces or scene is analysed again.
        for missing in [FACES, SCENE] {
            let mut bytes = valid.clone();
            let flags = u16::from_le_bytes([bytes[FLAGS_AT], bytes[FLAGS_AT + 1]]) & !missing;
            bytes[FLAGS_AT..FLAGS_AT + 2].copy_from_slice(&flags.to_le_bytes());
            rechecksum(&mut bytes);
            let mut cache = AnalysisCache::default();
            cache.install(
                decode_analysis(&bytes, MODEL, VERSION).unwrap(),
                BTreeMap::new(),
            );
            let known: Vec<_> = cache.known(false, 10).iter().map(|p| p.id).collect();
            assert!(known.contains(&1) && !known.contains(&2), "{known:?}");
            assert!(!cache.complete_results().0.contains_key(&2));
        }

        // From disk: one invalid score drops the whole analysis, so that every photo runs again,
        // and leaves the places alone.
        let dir = TestDir::new()?;
        let mut bytes = valid;
        bytes[SCORES_AT..SCORES_AT + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        rechecksum(&mut bytes);
        fs::write(dir.0.join(ANALYSIS_FILE), bytes)?;
        let (store, rx) = channel_store(&dir)?;
        store.save_locations(sample_locations());
        store.load(MODEL, VERSION.into());
        let (analysis, locations, _) = loaded(&rx);
        assert!(analysis.is_empty());
        assert_eq!(locations, sample_locations().entries);
        assert!(!dir.0.join(ANALYSIS_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_model_change_keeps_locations() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        store.load(MODEL + 1, VERSION.into());
        let (analysis, locations, _) = loaded(&rx);
        assert!(analysis.is_empty());
        assert_eq!(locations, sample_locations().entries);
        assert!(!dir.0.join(ANALYSIS_FILE).exists() && dir.0.join(LOCATION_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_gallery_version_change_drops_both() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        store.load(MODEL, "changed".into());
        let (analysis, locations, _) = loaded(&rx);
        assert!(analysis.is_empty() && locations.is_empty());
        assert!(!dir.0.join(ANALYSIS_FILE).exists() && !dir.0.join(LOCATION_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_late_save_after_delete_leaves_no_file() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        let late = Save {
            generation: store.generations.analysis.load(Ordering::SeqCst),
            snapshot: Snapshot::Analysis(sample_analysis()),
        };
        store.delete_analysis();
        assert_eq!(
            next_matching(&rx, |event| matches!(event, StoreEvent::Deleted { .. })),
            StoreEvent::Deleted { locations: false }
        );
        store.send(Command::Save(late));
        drop(store);
        assert!(!dir.0.join(ANALYSIS_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_delete_during_a_write_leaves_no_file() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let hook = WriteHook {
            before_rename: Some(Box::new(move || {
                ready_tx.send(()).unwrap();
                resume_rx.recv_timeout(WAIT).unwrap();
            })),
        };
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn_inner(
            dir.0.clone(),
            move |event| {
                let _ = tx.send(event);
            },
            hook,
        )?;
        store.save_analysis(sample_analysis());
        ready_rx.recv_timeout(WAIT).unwrap();
        assert!(dir.0.join("analysis.bin.tmp").exists());
        store.delete_analysis();
        resume_tx.send(()).unwrap();
        assert_eq!(
            next_matching(&rx, |event| matches!(event, StoreEvent::Deleted { .. })),
            StoreEvent::Deleted { locations: false }
        );
        drop(store);
        assert!(!dir.0.join(ANALYSIS_FILE).exists() && !dir.0.join("analysis.bin.tmp").exists());
        Ok(())
    }

    #[test]
    fn analysis_store_load_removes_left_over_temp_files() -> io::Result<()> {
        let dir = TestDir::new()?;
        for name in ["analysis.bin.tmp", "locations.bin.tmp"] {
            fs::write(dir.0.join(name), b"left over")?;
        }
        let (store, rx) = channel_store(&dir)?;
        store.load(MODEL, VERSION.into());
        next_matching(&rx, |event| matches!(event, StoreEvent::Loaded { .. }));
        assert!(!dir.0.join("analysis.bin.tmp").exists());
        assert!(!dir.0.join("locations.bin.tmp").exists());
        Ok(())
    }

    #[test]
    fn analysis_store_delete_removes_the_temp_file_too() -> io::Result<()> {
        let dir = TestDir::new()?;
        fs::write(dir.0.join(ANALYSIS_FILE), b"old")?;
        fs::write(dir.0.join("analysis.bin.tmp"), b"interrupted")?;
        let (store, _) = channel_store(&dir)?;
        store.delete_analysis();
        drop(store);
        assert!(!dir.0.join(ANALYSIS_FILE).exists() && !dir.0.join("analysis.bin.tmp").exists());
        Ok(())
    }

    #[test]
    fn analysis_store_deleting_locations_keeps_the_analysis() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        store.save_analysis(sample_analysis());
        store.save_locations(sample_locations());
        store.load(MODEL, VERSION.into());
        let _ = loaded(&rx);
        store.delete_locations();
        drop(store);
        assert!(dir.0.join(ANALYSIS_FILE).exists() && !dir.0.join(LOCATION_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_reports_a_failed_delete() -> io::Result<()> {
        let dir = TestDir::new()?;
        fs::create_dir(dir.0.join(ANALYSIS_FILE))?;
        fs::write(dir.0.join("analysis.bin.tmp"), b"interrupted")?;
        let (store, rx) = channel_store(&dir)?;
        store.delete_analysis();
        assert_eq!(
            rx.recv_timeout(WAIT).unwrap(),
            StoreEvent::DeleteFailed { locations: false }
        );
        assert!(!dir.0.join("analysis.bin.tmp").exists());
        Ok(())
    }

    #[test]
    fn analysis_store_coalesces_queued_saves_without_losing_either_file() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let first = std::sync::atomic::AtomicBool::new(true);
        let hook = WriteHook {
            before_rename: Some(Box::new(move || {
                if first.swap(false, Ordering::SeqCst) {
                    ready_tx.send(()).unwrap();
                    resume_rx.recv_timeout(WAIT).unwrap();
                }
            })),
        };
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn_inner(
            dir.0.clone(),
            move |event| {
                let _ = tx.send(event);
            },
            hook,
        )?;
        store.save_analysis(sample_analysis());
        ready_rx.recv_timeout(WAIT).unwrap();
        for id in [4, 5, 6] {
            let mut snapshot = sample_analysis();
            snapshot.entries.insert(id, analysis_entry(id as i64));
            store.save_analysis(snapshot);
            store.save_locations(sample_locations());
        }
        store.load(MODEL, VERSION.into());
        resume_tx.send(()).unwrap();
        let mut saves = 0;
        loop {
            match rx.recv_timeout(WAIT).unwrap() {
                StoreEvent::Saved { .. } => saves += 1,
                StoreEvent::Loaded {
                    analysis,
                    locations,
                    ..
                } => {
                    assert!(analysis.contains_key(&6));
                    assert!(!analysis.contains_key(&4) && !analysis.contains_key(&5));
                    assert_eq!(locations, sample_locations().entries);
                    break;
                }
                other => panic!("unexpected store event: {other:?}"),
            }
        }
        assert_eq!(saves, 3);
        Ok(())
    }

    #[test]
    fn analysis_store_queued_load_cannot_resurrect_deleted_analysis() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let hook = WriteHook {
            before_rename: Some(Box::new(move || {
                ready_tx.send(()).unwrap();
                resume_rx.recv_timeout(WAIT).unwrap();
            })),
        };
        // An already saved file must not be returned by a queued load if consent is withdrawn.
        fs::write(
            dir.0.join(ANALYSIS_FILE),
            encode_analysis(&sample_analysis()),
        )?;
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn_inner(
            dir.0.clone(),
            move |event| {
                let _ = tx.send(event);
            },
            hook,
        )?;
        store.save_locations(sample_locations());
        ready_rx.recv_timeout(WAIT).unwrap();
        store.load(MODEL, VERSION.into());
        store.delete_analysis();
        resume_tx.send(()).unwrap();
        let (analysis, locations, _) = loaded(&rx);
        assert!(analysis.is_empty());
        assert_eq!(locations, sample_locations().entries);
        drop(store);
        assert!(!dir.0.join(ANALYSIS_FILE).exists());
        Ok(())
    }

    #[test]
    fn analysis_store_keeps_a_place_for_every_gallery_photo() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        let count = MAX_LOCATION_RECORDS as u64 + 2;
        store.save_locations(LocationSnapshot {
            gallery_version: VERSION.into(),
            entries: (1..=count)
                .map(|id| {
                    let entry = LocationEntry {
                        stamp: id as i64,
                        size: (400, 300),
                        gps: None,
                        altitude_m: None,
                    };
                    (id, entry)
                })
                .collect(),
        });
        store.load(MODEL, VERSION.into());
        let (_, locations, ms) = loaded(&rx);
        println!("loaded {} places in {ms} ms", locations.len());
        assert_eq!(locations.len(), MAX_GALLERY_PHOTOS);
        assert!(!locations.contains_key(&2) && locations.contains_key(&count));
        Ok(())
    }

    #[test]
    fn an_unreadable_record_round_trips_and_older_records_stay_the_same_bytes() {
        let mut snapshot = sample_analysis();
        let before = encode_analysis(&snapshot);
        let decoded = decode_analysis(&before, MODEL, VERSION).unwrap();
        assert!(decoded.values().all(|entry| !entry.unreadable));
        snapshot.entries.get_mut(&2).unwrap().unreadable = true;
        let bytes = encode_analysis(&snapshot);
        assert_eq!(bytes.len(), before.len());
        assert_eq!(
            decode_analysis(&bytes, MODEL, VERSION).unwrap(),
            snapshot.entries
        );
    }

    #[test]
    fn analysis_store_holds_the_whole_gallery_and_caps_the_newest() -> io::Result<()> {
        let dir = TestDir::new()?;
        let (store, rx) = channel_store(&dir)?;
        let snapshot = AnalysisSnapshot {
            model_key: MODEL,
            gallery_version: VERSION.into(),
            entries: (1..=MAX_GALLERY_PHOTOS as u64 + 2)
                .map(|id| (id, analysis_entry(id as i64)))
                .collect(),
        };
        store.save_analysis(snapshot);
        store.load(MODEL, VERSION.into());
        let (analysis, _, ms) = loaded(&rx);
        println!("loaded {} records in {ms} ms", analysis.len());
        assert_eq!(analysis.len(), MAX_ANALYSIS_RECORDS);
        assert!(!analysis.contains_key(&1) && !analysis.contains_key(&2));
        assert!(analysis.contains_key(&(MAX_GALLERY_PHOTOS as u64 + 2)));
        Ok(())
    }
}
