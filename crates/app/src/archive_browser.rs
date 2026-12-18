//! Compatibility with the fork’s Windows archive associations and legacy paths.
use arke_core::archive::{self, ArchiveKind};
use arke_core::archive_path::ArchivePath;
use std::path::{Path, PathBuf};

pub(crate) fn kind(path: &Path) -> Option<ArchiveKind> {
    archive::archive_kind(&path.file_name()?.to_string_lossy())
}

pub(crate) fn root(path: &Path) -> PathBuf {
    ArchivePath::new(path, "").map_or_else(|| path.to_owned(), |a| a.to_path())
}

/// Legacy shell registrations hand us a physical path as if it were a folder.
pub(crate) fn shell_target(path: &Path) -> Option<PathBuf> {
    (kind(path).is_some() && std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
        .then(|| root(path))
}

#[cfg(test)]
#[test]
#[expect(
    non_snake_case,
    reason = "test name identifies the function or feature under test"
)]
fn TestShellTarget() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("archive.7z");
    let folder = temp.path().join("folder.zip");
    let missing = temp.path().join("missing.tar");
    std::fs::write(&file, []).unwrap();
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(shell_target(&file), Some(root(&file)));
    assert_eq!(shell_target(&folder), None);
    assert_eq!(shell_target(&missing), None);
    assert_eq!(shell_target(&root(&file)), None);
}

pub(crate) fn folder_target(path: PathBuf, is_dir: bool) -> Option<PathBuf> {
    if is_dir {
        Some(path)
    } else {
        crate::explorer::enter::as_folder(&path)
    }
}
