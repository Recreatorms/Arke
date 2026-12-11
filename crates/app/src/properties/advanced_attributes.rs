use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::Path;

use arke_core::wide;
use windows::{
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::*,
        System::{
            IO::DeviceIoControl, Ioctl::FSCTL_SET_COMPRESSION,
            SystemServices::FILE_FILE_COMPRESSION,
        },
    },
    core::PCWSTR,
};

pub(super) const ARCHIVE: u32 = FILE_ATTRIBUTE_ARCHIVE.0;
pub(super) const NO_INDEX: u32 = FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0;
pub(super) const COMPRESSED: u32 = FILE_ATTRIBUTE_COMPRESSED.0;
pub(super) const ENCRYPTED: u32 = FILE_ATTRIBUTE_ENCRYPTED.0;

pub(super) fn supported(path: &Path) -> u32 {
    let name = wide(path.as_os_str());
    let name = PCWSTR(name.as_ptr());
    let mut root = vec![0; 32768];
    let mut flags = 0;
    let mut status = u32::MAX;
    let mut supported = ARCHIVE | NO_INDEX;
    unsafe {
        if GetVolumePathNameW(name, &mut root).is_ok()
            && GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                None,
                None,
                None,
                Some(&raw mut flags),
                None,
            )
            .is_ok()
            && flags & FILE_FILE_COMPRESSION != 0
        {
            supported |= COMPRESSED;
        }
        if FileEncryptionStatusW(name, &raw mut status).is_ok() && matches!(status, 0 | 1) {
            supported |= ENCRYPTED;
        }
    }
    supported
}

fn compression(path: &Path, on: bool) -> io::Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let format = u16::from(on);
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_COMPRESSION,
            Some((&raw const format).cast()),
            size_of::<u16>() as u32,
            None,
            0,
            Some(&raw mut returned),
            None,
        )?;
    }
    Ok(())
}

fn change(path: &Path, attrs: u32, mask: u32, desired: u32) -> io::Result<()> {
    let changed = (attrs ^ desired) & mask;
    let wide_name = wide(path.as_os_str());
    let name = PCWSTR(wide_name.as_ptr());
    // Windows requires the existing storage format to be removed before switching formats.
    if changed & ENCRYPTED != 0 && desired & ENCRYPTED == 0 {
        unsafe {
            DecryptFileW(name, None)?;
        }
    }
    if changed & COMPRESSED != 0 {
        compression(path, desired & COMPRESSED != 0)?;
    }
    if changed & ENCRYPTED != 0 && desired & ENCRYPTED != 0 {
        unsafe {
            EncryptFileW(name)?;
        }
    }
    let ordinary = mask & (ARCHIVE | NO_INDEX);
    if ordinary != 0 {
        let current = fs::symlink_metadata(path)?.file_attributes();
        let value =
            ((current & crate::platform::windows::SETTABLE) & !ordinary) | (desired & ordinary);
        unsafe {
            SetFileAttributesW(
                name,
                if value == 0 {
                    FILE_ATTRIBUTE_NORMAL
                } else {
                    FILE_FLAGS_AND_ATTRIBUTES(value)
                },
            )?;
        }
    }
    Ok(())
}

pub(super) fn apply(root: &Path, mask: u32, desired: u32, recursive: bool) -> Result<(), String> {
    let mut paths = vec![root.to_owned()];
    while let Some(path) = paths.pop() {
        let at_path = |err: io::Error| format!("{} · {err}", path.display());
        let meta = fs::symlink_metadata(&path).map_err(at_path)?;
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            if path == root {
                return Err(at_path(io::Error::from(io::ErrorKind::Unsupported)));
            }
            continue;
        }
        change(&path, attrs, mask, desired).map_err(at_path)?;
        if recursive && meta.is_dir() {
            for entry in fs::read_dir(&path).map_err(at_path)? {
                paths.push(entry.map_err(at_path)?.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_compression_roundtrips_on_supported_volumes() {
        let temp = tempfile::tempdir().unwrap();
        if supported(temp.path()) & COMPRESSED == 0 {
            return;
        }
        for desired in [COMPRESSED, 0] {
            apply(temp.path(), COMPRESSED, desired, false).unwrap();
            assert_eq!(
                fs::metadata(temp.path()).unwrap().file_attributes() & COMPRESSED,
                desired
            );
        }
    }
    #[test]
    fn folder_attributes_respect_scope_and_preserve_unrelated_bits() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join("child");
        fs::create_dir(&child).unwrap();
        apply(temp.path(), ARCHIVE | NO_INDEX, 0, true).unwrap();
        apply(temp.path(), NO_INDEX, NO_INDEX, false).unwrap();
        assert_eq!(
            fs::metadata(&child).unwrap().file_attributes() & NO_INDEX,
            0
        );
        apply(temp.path(), ARCHIVE, ARCHIVE, true).unwrap();
        assert_ne!(fs::metadata(&child).unwrap().file_attributes() & ARCHIVE, 0);
        assert_eq!(
            fs::metadata(temp.path()).unwrap().file_attributes() & (ARCHIVE | NO_INDEX),
            ARCHIVE | NO_INDEX
        );
    }
}
