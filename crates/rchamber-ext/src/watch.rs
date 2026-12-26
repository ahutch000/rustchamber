//! Lightweight folder fingerprint used for hot reloading folder extensions.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::UNIX_EPOCH;

const MAX_FILES: usize = 500;

/// A stable-within-the-process fingerprint of every file in a package folder.
/// It hashes relative path, size and modification time. `None` means the
/// folder no longer exists or cannot be read.
pub fn folder_fingerprint(root: &Path) -> Option<u64> {
    let mut files = Vec::new();
    collect(root, root, &mut files, 0);
    if files.is_empty() && !root.is_dir() {
        return None;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = DefaultHasher::new();
    root.to_string_lossy().hash(&mut hasher);
    for (relative, len, modified) in files {
        relative.hash(&mut hasher);
        len.hash(&mut hasher);
        modified.hash(&mut hasher);
    }
    Some(hasher.finish())
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, u64, u128)>, depth: usize) {
    if depth > 16 || files.len() >= MAX_FILES {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        if files.len() >= MAX_FILES {
            return;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect(root, &path, files, depth + 1);
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        files.push((relative, metadata.len(), modified));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_when_a_file_is_edited_or_added() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("demo");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("rchamber.json"), "{}").unwrap();
        let first = folder_fingerprint(&package).unwrap();
        assert_eq!(first, folder_fingerprint(&package).unwrap());

        // Filesystem timestamps can be coarse; a new file changes the set
        // regardless of timestamp resolution.
        std::fs::write(package.join("main.lua"), "return 1").unwrap();
        let second = folder_fingerprint(&package).unwrap();
        assert_ne!(first, second);

        std::fs::write(package.join("main.lua"), "return 2 -- edited").unwrap();
        let third = folder_fingerprint(&package).unwrap();
        assert_ne!(second, third);
    }

    #[test]
    fn missing_folders_return_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(folder_fingerprint(&dir.path().join("nope")), None);
    }

    #[test]
    fn empty_existing_folders_still_have_a_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        assert!(folder_fingerprint(dir.path()).is_some());
    }
}
