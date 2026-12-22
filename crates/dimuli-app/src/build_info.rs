//! What this build was made from, as shown on the info screen and in the start log.

/// Short commit hash, with `-dirty` for uncommitted changes; empty if built without Git (see `build.rs`).
const GIT_COMMIT: &str = env!("DIMULI_GIT_COMMIT");

/// The app version followed by the commit, if known.
pub(crate) fn version() -> String {
    version_label(env!("CARGO_PKG_VERSION"), GIT_COMMIT)
}

fn version_label(version: &str, commit: &str) -> String {
    if commit.is_empty() {
        version.to_owned()
    } else {
        format!("{version} ({commit})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_appends_the_commit_in_parentheses() {
        assert_eq!(version_label("0.3.0", "f141d97"), "0.3.0 (f141d97)");
    }

    #[test]
    fn label_is_the_bare_version_without_a_commit() {
        assert_eq!(version_label("0.3.0", ""), "0.3.0");
    }

    #[test]
    fn label_keeps_the_dirty_marker() {
        assert_eq!(
            version_label("0.3.0", "f141d97-dirty"),
            "0.3.0 (f141d97-dirty)"
        );
    }
}
