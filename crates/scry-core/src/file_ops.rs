//! File-system work the server side does: the Explorer's file operations (spec 7.2: create,
//! rename, copy, move), the Trash helper shared with the Source Control discard action, and the
//! editor's file read and atomic write (spec 9.2).
//!
//! Paths are repo-relative, `/`-separated strings (like [`crate::FileEntry::path`]); the
//! helpers reject names that would leave the repository.

use std::path::{Path, PathBuf};

/// `parent/name`, with the root as the empty parent.
pub fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") }
}

/// A new entry's name: no separators, nothing that could escape the parent folder.
fn valid_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        Err("Enter a name".into())
    } else if name.contains('/') || name.contains('\\') {
        Err("A name can't contain a path separator".into())
    } else if name == "." || name == ".." {
        Err(format!("“{name}” isn't a valid name"))
    } else {
        Ok(name)
    }
}

fn parent_path(root: &Path, parent: &str) -> PathBuf {
    if parent.is_empty() { root.to_path_buf() } else { root.join(parent) }
}

fn exists_error(path: &Path) -> String {
    format!("{} already exists", path.display())
}

fn io_error(action: &str, path: &Path, error: std::io::Error) -> String {
    format!("Couldn't {action} {}: {error}", path.display())
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Creates a new empty file; an existing path is never overwritten. Returns its relative path.
pub fn create_file(root: &Path, parent: &str, name: &str) -> Result<String, String> {
    let name = valid_name(name)?;
    let parent_abs = parent_path(root, parent);
    std::fs::create_dir_all(&parent_abs).map_err(|e| io_error("create the folder", &parent_abs, e))?;
    let abs = parent_abs.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&abs)
        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { exists_error(&abs) } else { io_error("create", &abs, e) })?;
    Ok(join(parent, name))
}

/// Creates a new folder. Returns its relative path.
pub fn create_folder(root: &Path, parent: &str, name: &str) -> Result<String, String> {
    let name = valid_name(name)?;
    let parent_abs = parent_path(root, parent);
    std::fs::create_dir_all(&parent_abs).map_err(|e| io_error("create the folder", &parent_abs, e))?;
    let abs = parent_abs.join(name);
    std::fs::create_dir(&abs)
        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { exists_error(&abs) } else { io_error("create", &abs, e) })?;
    Ok(join(parent, name))
}

/// Renames an entry inside its folder. Returns its new relative path.
pub fn rename_path(root: &Path, from: &str, name: &str) -> Result<String, String> {
    let name = valid_name(name)?;
    let parent = parent_of(from);
    let abs = parent_path(root, parent);
    let source = root.join(from);
    let dest = abs.join(name);
    if source == dest {
        return Ok(from.to_string());
    }
    // On a case-insensitive disk, a rename that only changes case still "exists"; allow it when
    // both paths are the same entry.
    if dest.exists() && source.canonicalize().ok() != dest.canonicalize().ok() {
        return Err(exists_error(&dest));
    }
    std::fs::rename(&source, &dest).map_err(|e| io_error("rename", &source, e))?;
    Ok(join(parent, name))
}

/// Whether `path` is `dir` itself or inside it (on the relative path).
pub fn is_within(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// A destination name that isn't taken yet: `name copy`, `name copy 2`, … (keeping the extension).
fn free_copy_name(parent: &Path, name: &str) -> String {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    let suffix = |n: u32| if n == 1 { " copy".to_string() } else { format!(" copy {n}") };
    let candidate = |n: u32| match extension {
        Some(ext) => format!("{stem}{}.{ext}", suffix(n)),
        None => format!("{stem}{}", suffix(n)),
    };
    let mut n = 1;
    while parent.join(candidate(n)).exists() {
        n += 1;
    }
    candidate(n)
}

/// Copies a file or folder. Symlinks are copied as links, not followed: a link to a folder above
/// would otherwise copy forever, and a link to a file would turn into a copy of its target.
fn copy_recursively(source: &Path, dest: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(source)?.file_type();
    if kind.is_symlink() {
        copy_symlink(&std::fs::read_link(source)?, source, dest)
    } else if kind.is_dir() {
        std::fs::create_dir(dest)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_recursively(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(source, dest).map(|_| ())
    }
}

#[cfg(unix)]
fn copy_symlink(target: &Path, _source: &Path, dest: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, dest)
}

#[cfg(windows)]
fn copy_symlink(target: &Path, source: &Path, dest: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::os::windows::fs::symlink_dir(target, dest)
    } else {
        std::os::windows::fs::symlink_file(target, dest)
    }
}

/// Copies `from` into the folder `into` (never into itself), giving it a free “copy” name when
/// needed. Returns the new relative path.
pub fn copy_path(root: &Path, from: &str, into: &str) -> Result<String, String> {
    if is_within(into, from) {
        return Err("Can't copy a folder into itself".into());
    }
    let target = parent_path(root, into);
    std::fs::create_dir_all(&target).map_err(|e| io_error("create the folder", &target, e))?;
    let name = free_copy_name(&target, name_of(from));
    let dest = target.join(&name);
    let source = root.join(from);
    copy_recursively(&source, &dest).map_err(|e| io_error("copy", &source, e))?;
    Ok(join(into, &name))
}

/// Copies a file or folder from anywhere on disk (a Finder drop) into the folder `into`, giving it
/// a free “copy” name when the name is taken. Returns the new relative path.
pub fn copy_external(root: &Path, source: &Path, into: &str) -> Result<String, String> {
    let target = parent_path(root, into);
    if target.starts_with(source) {
        return Err("Can't copy a folder into itself".into());
    }
    let name = source.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("Can't copy {}", source.display()))?;
    std::fs::create_dir_all(&target).map_err(|e| io_error("create the folder", &target, e))?;
    let name = if target.join(name).symlink_metadata().is_ok() { free_copy_name(&target, name) } else { name.to_string() };
    copy_recursively(source, &target.join(&name)).map_err(|e| io_error("copy", source, e))?;
    Ok(join(into, &name))
}

/// A file or folder dropped from Finder onto a remote tree, read on the client to be written by
/// the server (client-server.md 4.5): its entries as paths inside it (`""` is the dropped file
/// itself), with their bytes, or `None` for folders. Symlinks are skipped.
pub fn read_upload(source: &Path) -> std::io::Result<Vec<(String, Option<Vec<u8>>)>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Option<Vec<u8>>)>) -> std::io::Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
            let path = join(prefix, &name);
            let kind = entry.file_type()?;
            if kind.is_dir() {
                out.push((path.clone(), None));
                walk(&entry.path(), &path, out)?;
            } else if kind.is_file() {
                out.push((path, Some(std::fs::read(entry.path())?)));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if source.is_dir() {
        out.push((String::new(), None));
        walk(source, "", &mut out)?;
    } else {
        out.push((String::new(), Some(std::fs::read(source)?)));
    }
    Ok(out)
}

/// Writes an upload (`read_upload`'s entries) named `name` into the folder `into`, under an
/// unused name as `copy_external` picks. Returns its relative path.
pub fn write_upload(root: &Path, into: &str, name: &str, entries: &[(String, Option<Vec<u8>>)]) -> Result<String, String> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(format!("Can't copy {name}"));
    }
    let target = parent_path(root, into);
    std::fs::create_dir_all(&target).map_err(|e| io_error("create the folder", &target, e))?;
    let name = if target.join(name).symlink_metadata().is_ok() { free_copy_name(&target, name) } else { name.to_string() };
    let dest = target.join(&name);
    for (path, data) in entries {
        if path.split('/').any(|part| part == ".." || part == ".") || path.starts_with('/') {
            return Err(format!("Can't copy {path}"));
        }
        let file = if path.is_empty() { dest.clone() } else { dest.join(path) };
        match data {
            None => std::fs::create_dir_all(&file).map_err(|e| io_error("create the folder", &file, e))?,
            Some(bytes) => std::fs::write(&file, bytes).map_err(|e| io_error("copy", &file, e))?,
        }
    }
    Ok(join(into, &name))
}

/// Moves `from` into the folder `into`. Returns the new relative path.
pub fn move_path(root: &Path, from: &str, into: &str) -> Result<String, String> {
    if is_within(into, from) {
        return Err("Can't move a folder into itself".into());
    }
    let name = name_of(from);
    let dest = parent_path(root, into).join(name);
    let source = root.join(from);
    if source == dest {
        return Ok(from.to_string());
    }
    if dest.exists() {
        return Err(exists_error(&dest));
    }
    std::fs::create_dir_all(parent_path(root, into)).map_err(|e| io_error("create the folder", &parent_path(root, into), e))?;
    std::fs::rename(&source, &dest).map_err(|e| io_error("move", &source, e))?;
    Ok(join(into, name))
}

/// Files larger than this aren't opened in the editor.
pub const MAX_EDIT_SIZE: u64 = 8 * 1024 * 1024;

/// Why a file can't be shown in the editor.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReadError {
    Binary,
    TooLarge(u64),
    Unreadable(String),
}

/// Reads a file for the editor: its text, or why it can't be shown.
pub fn read_text(path: &Path) -> Result<String, ReadError> {
    let size = std::fs::metadata(path).map_err(|e| ReadError::Unreadable(e.to_string()))?.len();
    if size > MAX_EDIT_SIZE {
        return Err(ReadError::TooLarge(size));
    }
    let bytes = std::fs::read(path).map_err(|e| ReadError::Unreadable(e.to_string()))?;
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Err(ReadError::Binary);
    }
    String::from_utf8(bytes).map_err(|_| ReadError::Binary)
}

/// Writes `text` to `path` atomically: a temp file in the same folder, then a rename (keeping the
/// file's permissions).
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.scry-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// `~` and `~/…` as the user's home on this machine.
pub fn expand_home(path: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)).unwrap_or_else(|| path.to_path_buf()),
        Err(_) => path.to_path_buf(),
    }
}

/// The most recently modified file in `dir` (`~` allowed) with extension `ext`, modified at or
/// after `since_ms` (Unix ms), and its modification time: an agent's newest plan file (spec 12.7).
pub fn newest_file(dir: &Path, ext: &str, since_ms: u64) -> Option<(PathBuf, u64)> {
    std::fs::read_dir(expand_home(dir))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == ext))
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            let ms = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
            (ms >= since_ms).then(|| (entry.path(), ms))
        })
        .max_by_key(|(_, ms)| *ms)
}

/// Moves a file or folder to the Trash (spec 6.6). Uses the system's file manager call rather
/// than scripting Finder, which would ask for automation permission and can leave `.DS_Store`
/// files in the repo.
#[cfg(target_os = "macos")]
pub fn move_to_trash(path: &Path) -> std::io::Result<()> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut context = trash::TrashContext::default();
    context.set_delete_method(DeleteMethod::NsFileManager);
    context.delete(path).map_err(|e| std::io::Error::other(e.to_string()))
}

/// Moves a file or folder to the system's trash / Recycle Bin (spec 6.6).
#[cfg(not(target_os = "macos"))]
pub fn move_to_trash(path: &Path) -> std::io::Result<()> {
    trash::delete(path).map_err(|e| std::io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_file_of_a_kind_since_a_time() {
        let dir = std::env::temp_dir().join(format!("scry-newest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub.md")).unwrap();
        assert_eq!(newest_file(&dir, "md", 0), None, "folders don't count");
        let set = |name: &str, secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, "x").unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            path
        };
        set("old.md", 1_000);
        let new = set("new.md", 2_000);
        set("newer.txt", 3_000);
        assert_eq!(newest_file(&dir, "md", 0), Some((new, 2_000_000)));
        assert_eq!(newest_file(&dir, "md", 2_000_001), None, "nothing since then");
        assert_eq!(newest_file(&dir.join("missing"), "md", 0), None);
        assert_eq!(expand_home(Path::new("/a/~")), PathBuf::from("/a/~"));
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(expand_home(Path::new("~/.claude/plans")), PathBuf::from(home).join(".claude/plans"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uploads_write_files_and_folders_under_unused_names() {
        let source = temp("scry-upload-src");
        std::fs::create_dir_all(source.join("dir/sub")).unwrap();
        std::fs::write(source.join("dir/a.txt"), "a").unwrap();
        std::fs::write(source.join("dir/sub/b.txt"), "b").unwrap();
        std::fs::write(source.join("one.txt"), "1").unwrap();
        let root = temp("scry-upload-dst");
        std::fs::write(root.join("one.txt"), "taken").unwrap();

        let folder = read_upload(&source.join("dir")).unwrap();
        assert_eq!(folder.iter().map(|(p, d)| (p.as_str(), d.is_some())).collect::<Vec<_>>(), [("", false), ("a.txt", true), ("sub", false), ("sub/b.txt", true)]);
        assert_eq!(write_upload(&root, "", "dir", &folder).unwrap(), "dir");
        assert_eq!(std::fs::read_to_string(root.join("dir/sub/b.txt")).unwrap(), "b");

        let file = read_upload(&source.join("one.txt")).unwrap();
        let copy = write_upload(&root, "", "one.txt", &file).unwrap();
        assert_ne!(copy, "one.txt", "an existing name gets a free one");
        assert_eq!(std::fs::read_to_string(root.join(&copy)).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(root.join("one.txt")).unwrap(), "taken");

        assert!(write_upload(&root, "", "../x", &file).is_err());
        assert!(write_upload(&root, "", "x", &[("../escape".into(), Some(vec![]))]).is_err());
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn temp(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("scry-file-ops-{prefix}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_files_and_folders_without_overwriting() {
        let root = temp("create");
        assert_eq!(create_file(&root, "src", "main.rs").unwrap(), "src/main.rs");
        assert!(root.join("src/main.rs").is_file());
        assert!(create_file(&root, "src", "main.rs").unwrap_err().contains("already exists"));
        assert_eq!(create_folder(&root, "", "empty").unwrap(), "empty");
        assert!(root.join("empty").is_dir());
        assert!(create_folder(&root, "", "empty").unwrap_err().contains("already exists"));
        assert!(create_file(&root, "", "../escape").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn renames_inside_the_same_folder() {
        let root = temp("rename");
        create_file(&root, "", "a.txt").unwrap();
        create_file(&root, "", "b.txt").unwrap();
        assert_eq!(rename_path(&root, "a.txt", "c.txt").unwrap(), "c.txt");
        assert!(root.join("c.txt").is_file());
        assert!(rename_path(&root, "c.txt", "b.txt").unwrap_err().contains("already exists"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_with_a_free_name() {
        let root = temp("copy");
        create_file(&root, "", "note.md").unwrap();
        assert_eq!(copy_path(&root, "note.md", "").unwrap(), "note copy.md");
        assert_eq!(copy_path(&root, "note.md", "").unwrap(), "note copy 2.md");
        create_folder(&root, "", "src").unwrap();
        assert!(copy_path(&root, "src", "src").unwrap_err().contains("itself"));

        // A link back up the tree is copied as a link, not followed forever.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("..", root.join("src/up")).unwrap();
            assert_eq!(copy_path(&root, "src", "").unwrap(), "src copy");
            let link = root.join("src copy/up");
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
            assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(".."));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_in_from_outside_the_repository() {
        let root = temp("external");
        let outside = temp("external-src");
        std::fs::write(outside.join("photo.png"), "png").unwrap();
        std::fs::create_dir_all(outside.join("assets/icons")).unwrap();
        std::fs::write(outside.join("assets/icons/a.svg"), "svg").unwrap();
        create_folder(&root, "", "docs").unwrap();

        assert_eq!(copy_external(&root, &outside.join("photo.png"), "docs").unwrap(), "docs/photo.png");
        assert_eq!(copy_external(&root, &outside.join("photo.png"), "docs").unwrap(), "docs/photo copy.png", "a taken name");
        assert_eq!(copy_external(&root, &outside.join("assets"), "").unwrap(), "assets");
        assert!(root.join("assets/icons/a.svg").is_file(), "folders copy whole");
        assert!(copy_external(&root, &root.join("docs"), "docs").unwrap_err().contains("itself"));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn moves_and_refuses_unknown_destinations() {
        let root = temp("move");
        create_folder(&root, "", "a").unwrap();
        create_folder(&root, "", "b").unwrap();
        assert_eq!(move_path(&root, "a", "b").unwrap(), "b/a");
        assert!(root.join("b/a").is_dir());
        assert!(move_path(&root, "b/a", "b/a").unwrap_err().contains("itself"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_write_replaces_the_file_and_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("scry-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("script.sh");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_atomic(&file, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_and_huge_files_are_not_opened() {
        let dir = std::env::temp_dir().join(format!("scry-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), [0u8, 1, 2]).unwrap();
        std::fs::write(dir.join("a.txt"), "hi").unwrap();
        assert_eq!(read_text(&dir.join("a.bin")), Err(ReadError::Binary));
        assert_eq!(read_text(&dir.join("a.txt")), Ok("hi".to_string()));
        assert!(matches!(read_text(&dir.join("missing")), Err(ReadError::Unreadable(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
