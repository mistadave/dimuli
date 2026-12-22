//! Atomic writes shared by settings and the gallery result store.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    write_atomic_if(dir, name, bytes, || true).map(|_| ())
}

/// Checks permission after syncing the temporary file, immediately before publication.
pub(crate) fn write_atomic_if(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    publish: impl FnOnce() -> bool,
) -> io::Result<bool> {
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{name}.tmp"));
    let result = (|| {
        remove_if_exists(&temp)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if !publish() {
            return Ok(false);
        }
        fs::rename(&temp, dir.join(name))?;
        sync_dir(dir);
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = remove_if_exists(&temp);
    }
    result
}

/// Removes the temporary file an interrupted write of `name` left behind.
pub(crate) fn remove_temp(dir: &Path, name: &str) -> io::Result<()> {
    remove_if_exists(&dir.join(format!("{name}.tmp")))
}

/// Always attempts removal of both the published file and its temporary counterpart.
pub(crate) fn remove_with_temp(dir: &Path, name: &str) -> io::Result<()> {
    let file = remove_if_exists(&dir.join(name));
    let temp = remove_if_exists(&dir.join(format!("{name}.tmp")));
    let result = file.and(temp);
    if result.is_ok() && dir.is_dir() {
        sync_dir(dir);
    }
    result
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Persist the rename or removal where directory syncing is supported.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Err(error) = fs::File::open(dir).and_then(|d| d.sync_all()) {
        log::warn!("cannot sync data directory: {}", error.kind());
    }
    #[cfg(not(unix))]
    let _ = dir;
}
