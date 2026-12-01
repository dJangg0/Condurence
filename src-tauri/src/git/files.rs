//! Browsing a workspace's files: every tracked file plus untracked files that are not ignored, and
//! the text of one of them.
//!
//! Git decides what can be seen. A file that git ignores, such as build output, is neither listed nor
//! readable, and a symlink that leads outside the workspace is refused. The one exception is a `.env`
//! file: it is listed and readable even when git ignores it, so secrets can be typed in by hand. A person
//! can edit any listed file, and a `.env` file can also be created; nothing outside the listing is written. The UI never
//! hands over a path it did not get from the listing, but the check is made here as well, because
//! the command is reachable from the webview.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use super::cmd;
use crate::error::{AppError, AppResult};

/// Files listed at most. A repository larger than this is shown truncated rather than freezing the tree.
pub const MAX_LISTED_FILES: usize = 20_000;
/// Bytes of a file returned at most. The rest is cut and flagged `truncated`.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// A file is binary when its first bytes hold a NUL, the check git itself uses.
const BINARY_SNIFF_BYTES: usize = 8000;

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileListing {
    /// Workspace-relative paths with `/` separators, sorted.
    pub files: Vec<String>,
    /// More files exist than `MAX_LISTED_FILES`.
    pub truncated: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileContent {
    pub path: String,
    /// Lossy UTF-8 text. Empty for a binary file.
    pub content: String,
    pub binary: bool,
    /// The file is longer than `MAX_FILE_BYTES` and `content` is its beginning.
    pub truncated: bool,
    /// Size on disk in bytes.
    pub size: u64,
    /// Last modification, in milliseconds since the epoch. A save hands it back so a file that changed
    /// since it was read is not overwritten.
    pub modified: u64,
}

fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// The files of the workspace as they are now: tracked files that still exist, plus untracked files
/// that are not ignored.
pub async fn list_files(worktree: &Path) -> AppResult<FileListing> {
    let mut output = cmd::run(worktree, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).await?;
    // `.env` files are usually ignored, so they are asked for separately. `--directory` keeps ignored
    // folders such as node_modules from being walked entry by entry.
    let ignored = cmd::run(worktree, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"])
        .await
        .unwrap_or_default();
    for entry in ignored.split('\0').filter(|entry| is_env_file(entry)) {
        output.push_str(entry);
        output.push('\0');
    }
    let root = worktree.to_path_buf();
    // Stat every entry off the async threads: a large repository has thousands.
    tokio::task::spawn_blocking(move || existing_files(&root, &output))
        .await
        .map_err(|e| AppError::msg(format!("listing files failed: {e}")))
}

/// Keeps the entries that are files on disk. The index still names a tracked file that was deleted
/// from the working tree, and a submodule or nested repository shows up as a directory.
fn existing_files(root: &Path, nul_separated: &str) -> FileListing {
    let mut files = BTreeSet::new();
    for entry in nul_separated.split('\0').filter(|entry| !entry.is_empty()) {
        if entry.ends_with('/') {
            continue;
        }
        match std::fs::symlink_metadata(root.join(entry)) {
            Ok(meta) if !meta.is_dir() => {
                files.insert(entry.to_string());
            }
            _ => {}
        }
    }
    let truncated = files.len() > MAX_LISTED_FILES;
    FileListing { files: files.into_iter().take(MAX_LISTED_FILES).collect(), truncated }
}

/// Whether a workspace-relative path is a `.env` file: `.env`, or `.env.` followed by a name such as
/// `.env.local`. These are the only files the app writes.
pub fn is_env_file(relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    !relative.ends_with('/') && (name == ".env" || (name.starts_with(".env.") && name.len() > ".env.".len()))
}

/// Reads one listed file. Fails for a path git does not list, one outside the workspace, or a
/// directory.
pub async fn read_file(worktree: &Path, relative: &str) -> AppResult<FileContent> {
    let relative = checked_relative(relative)?;
    // Git has the last word on whether the file is part of the workspace: an ignored path is not.
    ensure_listed(worktree, relative).await?;

    let root = worktree.to_path_buf();
    let relative = relative.to_string();
    tokio::task::spawn_blocking(move || read_inside(&root, &relative))
        .await
        .map_err(|e| AppError::msg(format!("reading the file failed: {e}")))?
}

/// Fails unless the path is a file of the workspace as the listing shows it. A `.env` file always counts,
/// even when git ignores it, so it can be edited. Git has the last word on the rest: an ignored path is not.
async fn ensure_listed(worktree: &Path, relative: &str) -> AppResult<()> {
    if is_env_file(relative) {
        return Ok(());
    }
    let pathspec = format!(":(literal){relative}");
    let listed = cmd::run(worktree, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", &pathspec]).await?;
    if listed.split('\0').all(|entry| entry != relative) {
        return Err(AppError::msg(format!("{relative} is not a file of this workspace")));
    }
    Ok(())
}

/// Writes a file of the workspace: any file the listing shows, or a `.env` file, which is created when it
/// does not exist. Paths outside the workspace and `.git` are refused, links that lead out are not written
/// through, and a new file is readable by its owner only.
///
/// `expected_modified` is the `modified` of the content the edit started from. When the file exists and has
/// changed since, nothing is written, so an agent's edit is not overwritten. It is `None` for a new file.
/// Returns the new modification time.
pub async fn write_file(worktree: &Path, relative: &str, content: String, expected_modified: Option<u64>) -> AppResult<u64> {
    let relative = checked_relative(relative)?.to_string();
    ensure_listed(worktree, &relative).await?;
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err(AppError::msg(format!("{relative} is larger than the {} KB the editor saves", MAX_FILE_BYTES / 1024)));
    }
    let root = worktree.to_path_buf();
    tokio::task::spawn_blocking(move || write_inside(&root, &relative, &content, expected_modified))
        .await
        .map_err(|e| AppError::msg(format!("saving the file failed: {e}")))?
}

fn write_inside(root: &Path, relative: &str, content: &str, expected_modified: Option<u64>) -> AppResult<u64> {
    use std::io::Write;
    let canonical_root = root.canonicalize()?;
    let target = canonical_root.join(relative);
    // Resolve the folder, and the file itself when it exists, so a link cannot lead the write outside.
    let parent = target.parent().unwrap_or(&canonical_root).canonicalize().map_err(|_| AppError::msg(format!("the folder of {relative} does not exist")))?;
    if !parent.starts_with(&canonical_root) {
        return Err(AppError::msg(format!("{relative} points outside the workspace")));
    }
    let target = parent.join(target.file_name().unwrap_or_default());
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        let real = target.canonicalize().map_err(|_| AppError::msg(format!("{relative} is a broken link")))?;
        if !real.starts_with(&canonical_root) {
            return Err(AppError::msg(format!("{relative} points outside the workspace")));
        }
        if meta.is_dir() {
            return Err(AppError::msg(format!("{relative} is not a file")));
        }
        let meta_now = std::fs::metadata(&target)?;
        if expected_modified.is_some_and(|expected| expected != modified_ms(&meta_now)) {
            return Err(AppError::msg(format!("{relative} changed on disk since it was opened. Reload it before saving.")));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&target)?;
    file.write_all(content.as_bytes())?;
    Ok(modified_ms(&file.metadata()?))
}

/// A workspace-relative path with no way out: not empty, not absolute, no `..`, not inside `.git`.
fn checked_relative(path: &str) -> AppResult<&str> {
    let candidate = Path::new(path);
    let mut components = candidate.components().peekable();
    let escapes = path.is_empty()
        || candidate.is_absolute()
        || components.peek().is_none()
        || candidate.components().any(|component| !matches!(component, Component::Normal(_)))
        || matches!(components.peek(), Some(Component::Normal(first)) if *first == ".git");
    if escapes {
        return Err(AppError::msg(format!("'{path}' is not a path inside the workspace")));
    }
    Ok(path)
}

fn read_inside(root: &Path, relative: &str) -> AppResult<FileContent> {
    let canonical_root = root.canonicalize()?;
    let target: PathBuf = canonical_root
        .join(relative)
        .canonicalize()
        .map_err(|_| AppError::msg(format!("{relative} no longer exists in this workspace")))?;
    // Resolving symlinks first means a link to /etc/passwd cannot pass as a workspace file.
    if !target.starts_with(&canonical_root) {
        return Err(AppError::msg(format!("{relative} points outside the workspace")));
    }
    let meta = std::fs::metadata(&target)?;
    if !meta.is_file() {
        return Err(AppError::msg(format!("{relative} is not a file")));
    }

    let size = meta.len();
    let mut bytes = Vec::new();
    std::fs::File::open(&target)?.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    // Bytes that are not valid UTF-8 would be rewritten by a save, so such a file is shown as binary.
    // A file cut at the size limit may end mid-character, which is fine because it is not editable.
    let binary = bytes.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0)
        || (size <= MAX_FILE_BYTES && std::str::from_utf8(&bytes).is_err());
    Ok(FileContent {
        path: relative.to_string(),
        content: if binary { String::new() } else { String::from_utf8_lossy(&bytes).into_owned() },
        binary,
        truncated: size > MAX_FILE_BYTES,
        size,
        modified: modified_ms(&meta),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_leave_the_workspace_are_refused() {
        for bad in ["", "/etc/passwd", "../outside", "src/../../outside", ".git/config", "./a"] {
            assert!(checked_relative(bad).is_err(), "{bad:?} should be refused");
        }
        for good in ["README.md", "src/lib/a.ts", "dir with space/file.txt", ".github/workflows/ci.yml", ".gitignore"] {
            assert_eq!(checked_relative(good).unwrap(), good);
        }
    }

    #[test]
    fn the_listing_drops_directories_and_deleted_files_and_removes_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("nested-repo")).unwrap();
        std::fs::write(tmp.path().join("b.txt"), "b").unwrap();
        std::fs::write(tmp.path().join("a.txt"), "a").unwrap();

        // `gone.txt` is still in the index but not on disk, `nested-repo` is a directory, and the
        // conflicted `a.txt` appears once per stage.
        let listing = existing_files(tmp.path(), "b.txt\0a.txt\0a.txt\0gone.txt\0nested-repo\0nested-repo/\0");
        assert_eq!(listing.files, ["a.txt", "b.txt"]);
        assert!(!listing.truncated);
    }

    #[test]
    fn only_env_files_count_as_editable() {
        for yes in [".env", ".env.local", "api/.env", "a/b/.env.production"] {
            assert!(is_env_file(yes), "{yes}");
        }
        for no in ["env", ".envrc", ".env.", "src/main.rs", "dir/.env/", "x.env", ".environment"] {
            assert!(!is_env_file(no), "{no}");
        }
    }

    async fn git(dir: &Path, args: &[&str]) {
        let out = cmd::raw(dir, args).await.unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[tokio::test]
    async fn any_listed_file_and_an_env_file_can_be_written_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q"]).await;
        std::fs::write(tmp.path().join(".gitignore"), "dist/\n.env\n").unwrap();
        std::fs::write(tmp.path().join("app.ts"), "a").unwrap();
        std::fs::create_dir(tmp.path().join("dist")).unwrap();
        std::fs::write(tmp.path().join("dist/out.js"), "o").unwrap();

        write_file(tmp.path(), "app.ts", "b".into(), None).await.unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("app.ts")).unwrap(), "b");
        write_file(tmp.path(), ".env", "TOKEN=1\n".into(), None).await.unwrap();
        write_file(tmp.path(), ".env", "TOKEN=2\n".into(), None).await.unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join(".env")).unwrap(), "TOKEN=2\n");
        for bad in ["../x", "/tmp/x", ".git/config", "dist/out.js", "new.ts", "missing/.env"] {
            assert!(write_file(tmp.path(), bad, "x".into(), None).await.is_err(), "{bad} should be refused");
        }
        assert_eq!(std::fs::read_to_string(tmp.path().join("dist/out.js")).unwrap(), "o");
    }

    #[tokio::test]
    async fn a_file_changed_since_it_was_read_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q"]).await;
        std::fs::write(tmp.path().join("app.ts"), "a").unwrap();
        let opened = read_inside(tmp.path(), "app.ts").unwrap();
        // Another writer saves in between, a moment later than the read.
        std::fs::write(tmp.path().join("app.ts"), "theirs").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(tmp.path().join("app.ts")).unwrap().set_modified(later).unwrap();
        assert!(write_file(tmp.path(), "app.ts", "mine".into(), Some(opened.modified)).await.is_err());
        assert_eq!(std::fs::read_to_string(tmp.path().join("app.ts")).unwrap(), "theirs");
        let current = read_inside(tmp.path(), "app.ts").unwrap();
        write_file(tmp.path(), "app.ts", "mine".into(), Some(current.modified)).await.unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("app.ts")).unwrap(), "mine");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_env_link_to_a_file_outside_is_not_written_through() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, tmp.path().join(".env")).unwrap();
        assert!(write_file(tmp.path(), ".env", "x".into(), None).await.is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }
}
