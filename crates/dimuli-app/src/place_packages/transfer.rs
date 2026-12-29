//! What a pack transfer shares with its job: why a fetch fails, how it is cancelled and how long
//! one file may take. The platform's reader reports to [`Control`]; the job decides what follows.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Time every file gets on top of what its size allows at [`SLOWEST_BYTES_PER_SECOND`].
const BASE_TIME: Duration = Duration::from_secs(60);
/// A transfer that is slower than this on average runs out of time.
const SLOWEST_BYTES_PER_SECOND: u64 = 20_000;

/// Why a file was not fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// The user cancelled the job.
    Cancelled,
    /// The file took longer than [`time_limit`].
    TimedOut,
    /// The connection failed or the server has a problem of its own (5xx).
    Transport,
    /// The server answered, but not with the file (redirect, 4xx, too large).
    Rejected,
    /// The server asks to stop asking (429).
    RateLimited,
}

/// A fetched file and the SHA-256 of what arrived, as lowercase hex.
pub struct Download {
    pub(crate) data: Vec<u8>,
    pub(crate) sha256: String,
}

/// A blocking reader of one published file: address, largest accepted size in bytes and the
/// control it reports its progress to.
pub(crate) type Fetch =
    Box<dyn Fn(&str, usize, &Arc<Control>) -> Result<Download, FetchError> + Send>;

/// How long one file of `bytes` may take.
pub(crate) fn time_limit(bytes: usize) -> Duration {
    let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
    BASE_TIME.saturating_add(Duration::from_millis(
        bytes.saturating_mul(1000) / SLOWEST_BYTES_PER_SECOND,
    ))
}

#[derive(Default)]
struct Progress {
    /// `None` until a transfer starts.
    deadline: Option<Instant>,
    /// Bytes of the running transfer.
    received: usize,
    finished: Vec<String>,
    finished_bytes: usize,
    /// Size of the packs that were given up.
    skipped_bytes: usize,
}

/// How far a job is, read in one step so that the numbers fit together.
pub(crate) struct Snapshot {
    /// The countries installed so far.
    pub(crate) finished: Vec<String>,
    pub(crate) finished_bytes: usize,
    pub(crate) skipped_bytes: usize,
    /// Bytes of the running file received so far.
    pub(crate) received: usize,
}

/// Shared between the job, its reader and whoever watches or cancels it.
#[derive(Default)]
pub struct Control {
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
    /// Cancels once this many packs are finished: a cancel exactly between two of them.
    #[cfg(test)]
    cancel_after: std::sync::atomic::AtomicUsize,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        // Only plain values are stored, so they stay usable after a panic elsewhere.
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the job to stop; finished packs stay.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Starts the clock for a file of `bytes`.
    pub(crate) fn start_pack(&self, bytes: usize, now: Instant) {
        let mut progress = self.lock();
        progress.deadline = now.checked_add(time_limit(bytes));
        progress.received = 0;
    }

    /// Whether the running transfer may go on.
    pub(crate) fn check(&self, now: Instant) -> Result<(), FetchError> {
        if self.is_cancelled() {
            Err(FetchError::Cancelled)
        } else if self.lock().deadline.is_some_and(|deadline| now > deadline) {
            Err(FetchError::TimedOut)
        } else {
            Ok(())
        }
    }

    /// Takes over how many bytes of the running file arrived; an error tells the reader to stop.
    pub(crate) fn progress(&self, received: usize, now: Instant) -> Result<(), FetchError> {
        self.check(now)?;
        self.lock().received = received;
        Ok(())
    }

    /// Counts an installed pack.
    pub(crate) fn finish_pack(&self, code: &str, bytes: usize) {
        let mut progress = self.lock();
        progress.finished.push(code.to_owned());
        progress.finished_bytes = progress.finished_bytes.saturating_add(bytes);
        progress.received = 0;
        #[cfg(test)]
        if progress.finished.len() == self.cancel_after.load(Ordering::Relaxed) {
            self.cancel();
        }
    }

    /// Gives up a pack: it is done without being installed.
    pub(crate) fn skip_pack(&self, bytes: usize) {
        let mut progress = self.lock();
        progress.skipped_bytes = progress.skipped_bytes.saturating_add(bytes);
        progress.received = 0;
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        let progress = self.lock();
        Snapshot {
            finished: progress.finished.clone(),
            finished_bytes: progress.finished_bytes,
            skipped_bytes: progress.skipped_bytes,
            received: progress.received,
        }
    }

    #[cfg(test)]
    pub(crate) fn cancel_after_packs(&self, packs: usize) {
        self.cancel_after.store(packs, Ordering::Relaxed);
    }
}

/// Status byte and SHA-256 in front of the data.
#[cfg(any(target_os = "android", test))]
const FRAME_HEADER: usize = 33;

/// Reads what the Android downloader returns: one status byte (0 ok, 1 cancelled, 2 rejected,
/// 3 transport, 4 too many requests), 32 bytes SHA-256, then the data. Anything else counts as a
/// failed transfer.
#[cfg(any(target_os = "android", test))]
pub(crate) fn parse_frame(mut frame: Vec<u8>) -> Result<Download, FetchError> {
    let (Some(&status), Some(digest)) = (frame.first(), frame.get(1..FRAME_HEADER)) else {
        return Err(FetchError::Transport);
    };
    match status {
        0 => {}
        1 => return Err(FetchError::Cancelled),
        2 => return Err(FetchError::Rejected),
        4 => return Err(FetchError::RateLimited),
        _ => return Err(FetchError::Transport),
    }
    let sha256 = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    frame.drain(..FRAME_HEADER);
    Ok(Download {
        data: frame,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(status: u8, data: &[u8]) -> Vec<u8> {
        let mut frame = vec![status];
        frame.extend([0xab; 32]);
        frame.extend_from_slice(data);
        frame
    }

    #[test]
    fn place_frame_parser_reads_data_checksum_and_status() {
        let download = parse_frame(frame(0, b"data")).expect("a download");
        assert_eq!(download.data, b"data");
        assert_eq!(download.sha256, "ab".repeat(32));
        assert!(parse_frame(frame(0, b"")).is_ok_and(|download| download.data.is_empty()));
        for (status, error) in [
            (1, FetchError::Cancelled),
            (2, FetchError::Rejected),
            (3, FetchError::Transport),
            (4, FetchError::RateLimited),
        ] {
            assert_eq!(parse_frame(frame(status, b"")).err(), Some(error));
        }
    }

    #[test]
    fn place_frame_parser_rejects_short_and_unknown_input() {
        let short = frame(0, b"")[..32].to_vec();
        for input in [
            Vec::new(),
            vec![0],
            vec![2],
            short,
            frame(5, b"x"),
            frame(255, b""),
        ] {
            assert_eq!(parse_frame(input).err(), Some(FetchError::Transport));
        }
    }

    #[test]
    fn place_time_limit_grows_with_the_size() {
        assert_eq!(time_limit(0), Duration::from_secs(60));
        assert_eq!(time_limit(20_000), Duration::from_secs(61));
        assert_eq!(time_limit(12 * 1024 * 1024).as_secs(), 689);
        assert!(time_limit(usize::MAX) > Duration::from_secs(689));
    }

    #[test]
    fn place_deadline_ends_a_trickling_download() {
        let control = Control::default();
        let start = Instant::now();
        assert_eq!(control.check(start), Ok(()));
        control.start_pack(20_000, start);
        assert_eq!(control.progress(1, start + Duration::from_secs(61)), Ok(()));
        assert_eq!(
            control.progress(2, start + Duration::from_secs(62)),
            Err(FetchError::TimedOut)
        );
        assert_eq!(control.snapshot().received, 1);
        // The next file gets its own time.
        control.start_pack(20_000, start + Duration::from_secs(62));
        assert_eq!(control.snapshot().received, 0);
        assert_eq!(control.check(start + Duration::from_secs(120)), Ok(()));
        control.cancel();
        assert_eq!(control.check(start), Err(FetchError::Cancelled));
    }
}
