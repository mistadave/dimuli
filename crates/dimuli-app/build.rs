use std::path::{Path, PathBuf};
use std::process::Command;

/// Everything that goes into the app, relative to the repository root: uncommitted changes to these
/// tracked files mark the build as dirty. `android/app/build.gradle.kts` (`buildRust`) has the same list.
const BUILD_INPUTS: [&str; 11] = [
    "Cargo.toml",
    "Cargo.lock",
    "crates",
    "android/app/src/main/AndroidManifest.xml",
    "android/app/src/main/kotlin",
    "android/app/src/main/res",
    "android/app/src/main/keepRules",
    "android/app/build.gradle.kts",
    "android/build.gradle.kts",
    "android/settings.gradle.kts",
    "android/gradle.properties",
];

fn main() -> Result<(), slint_build::CompileError> {
    embed_git_commit();
    slint_build::compile("ui/app.slint")
}

/// Sets `DIMULI_GIT_COMMIT` to the short hash (plus `-dirty`), or to nothing without Git or a repository.
fn embed_git_commit() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=GIT_DIR");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let commit = git_commit(&root).unwrap_or_default();
    println!("cargo:rustc-env=DIMULI_GIT_COMMIT={commit}");
}

/// Also tells Cargo when to run this script again: any `rerun-if-changed` replaces its default trigger.
fn git_commit(root: &Path) -> Option<String> {
    // A source archive unpacked inside some other repository must not report that repository's commit.
    let top_level = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&top_level).canonicalize().ok()? != root.canonicalize().ok()? {
        return None;
    }
    watch_commit_inputs(root);
    let hash = git(root, &["rev-parse", "--short=7", "HEAD"])?;
    let mut status = vec![
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
        "--",
    ];
    status.extend(BUILD_INPUTS);
    let changes = git(root, &status)?;
    let suffix = if changes.is_empty() { "" } else { "-dirty" };
    Some(format!("{hash}{suffix}"))
}

/// Watches the build inputs and the files Git touches when `HEAD` moves.
fn watch_commit_inputs(root: &Path) {
    let mut git_names = vec![
        "HEAD".to_owned(),
        "packed-refs".to_owned(),
        // Changes on every commit, also while the branch ref exists only in packed-refs.
        "logs/HEAD".to_owned(),
    ];
    git_names.extend(git(root, &["symbolic-ref", "-q", "HEAD"]));
    let git_files = git_names
        .iter()
        .filter_map(|name| git(root, &["rev-parse", "--git-path", name]))
        .map(PathBuf::from);
    for path in BUILD_INPUTS.iter().map(PathBuf::from).chain(git_files) {
        let path = root.join(path);
        // A missing path would make Cargo run this script on every build.
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

/// Trimmed output of a successful `git` call in `root`.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}
