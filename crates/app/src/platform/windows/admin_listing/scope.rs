//! Directory handles keep a session bound to the root accepted at the UAC prompt.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};

use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_TOO_LARGE, ERROR_NO_MORE_FILES, HANDLE, OBJ_CASE_INSENSITIVE,
    OBJ_DONT_REPARSE, RtlNtStatusToDosError, STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_EXTD_DIR_INFO,
    FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileIdExtdDirectoryInfo, FileIdExtdDirectoryRestartInfo, GetFileInformationByHandleEx,
    SYNCHRONIZE,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::PWSTR;

use super::{MAX_ROWS, Row};

pub(super) struct Root(std::fs::File);

impl Root {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let directory = std::fs::OpenOptions::new()
            .access_mode((FILE_LIST_DIRECTORY | SYNCHRONIZE).0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        if !directory.metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self(directory))
    }

    pub(super) fn list(&self, path: &Path) -> io::Result<Vec<Row>> {
        let root = HANDLE(self.0.as_raw_handle());
        if path.as_os_str().is_empty() {
            return rows(root);
        }
        let child = open_child(root, path)?;
        rows(HANDLE(child.as_raw_handle()))
    }
}

fn denied() -> io::Error {
    io::Error::from_raw_os_error(ERROR_ACCESS_DENIED.0 as i32)
}

fn open_child(root: HANDLE, path: &Path) -> io::Result<OwnedHandle> {
    let mut relative = PathBuf::new();
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(denied());
        };
        if name.encode_wide().any(|ch| ch == 0 || ch == b':' as u16) {
            return Err(denied());
        }
        relative.push(name);
    }
    let mut wide: Vec<_> = relative.as_os_str().encode_wide().collect();
    let len = u16::try_from(wide.len() * 2).map_err(|_| denied())?;
    if len == 0 {
        return Err(denied());
    }
    let name = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: PWSTR(wide.as_mut_ptr()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root,
        ObjectName: &raw const name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut status_block = IO_STATUS_BLOCK::default();
    let mut handle = HANDLE::default();
    // SAFETY: the name, root and out-pointers live for the synchronous open. The kernel resolves
    // the path from the approved directory handle and refuses junctions or symlinks.
    let status = unsafe {
        NtOpenFile(
            &raw mut handle,
            (FILE_LIST_DIRECTORY | SYNCHRONIZE).0,
            &raw const attributes,
            &raw mut status_block,
            (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
            (FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT).0,
        )
    };
    if status == STATUS_REPARSE_POINT_ENCOUNTERED {
        return Err(denied());
    }
    if status.0 < 0 {
        // SAFETY: conversion accepts the NTSTATUS returned by NtOpenFile.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    // SAFETY: a successful NtOpenFile transfers one live handle to the caller.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

fn rows(directory: HANDLE) -> io::Result<Vec<Row>> {
    const BUFFER_BYTES: usize = 64 * 1024;
    // Windows aligns directory records to eight bytes.
    let mut buffer = vec![0_u64; BUFFER_BYTES / size_of::<u64>()];
    let mut class = FileIdExtdDirectoryRestartInfo;
    let mut rows = Vec::new();
    loop {
        // SAFETY: this is an open directory handle and a writable, aligned buffer of the stated size.
        let result = unsafe {
            GetFileInformationByHandleEx(
                directory,
                class,
                buffer.as_mut_ptr().cast(),
                BUFFER_BYTES as u32,
            )
        };
        match result {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => return Ok(rows),
            Err(error) => {
                return Err(io::Error::from_raw_os_error(i32::from(
                    error.code().0 as u16,
                )));
            }
        }
        // SAFETY: the initialized allocation contains exactly BUFFER_BYTES bytes.
        let bytes =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), BUFFER_BYTES) };
        append_rows(bytes, &mut rows)?;
        class = FileIdExtdDirectoryInfo;
    }
}

fn append_rows(bytes: &[u8], rows: &mut Vec<Row>) -> io::Result<()> {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    const NAME_OFFSET: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut rest = bytes;
    loop {
        if rest.len() < size_of::<FILE_ID_EXTD_DIR_INFO>() {
            return Err(invalid());
        }
        // SAFETY: the fixed header fits the initialized slice and consists of integer fields.
        let info = unsafe {
            rest.as_ptr()
                .cast::<FILE_ID_EXTD_DIR_INFO>()
                .read_unaligned()
        };
        let len = info.FileNameLength as usize;
        if len == 0 || len % 2 != 0 {
            return Err(invalid());
        }
        let name_end = NAME_OFFSET.checked_add(len).ok_or_else(invalid)?;
        let name_bytes = rest.get(NAME_OFFSET..name_end).ok_or_else(invalid)?;
        let name: Vec<_> = name_bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        let name = String::from_utf16_lossy(&name);
        if name != "." && name != ".." {
            if rows.len() == MAX_ROWS {
                return Err(io::Error::from_raw_os_error(ERROR_FILE_TOO_LARGE.0 as i32));
            }
            let time = |ticks| {
                u64::try_from(ticks)
                    .ok()
                    .and_then(arke_core::time::system_time_from_filetime)
            };
            rows.push(Row {
                name,
                dir: info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
                link: info.ReparsePointTag & NAME_SURROGATE != 0,
                size: info.EndOfFile.max(0) as u64,
                modified: time(info.LastWriteTime),
                created: time(info.CreationTime),
                attributes: info.FileAttributes,
            });
        }
        let next = info.NextEntryOffset as usize;
        if next == 0 {
            return Ok(());
        }
        if next < name_end {
            return Err(invalid());
        }
        rest = rest.get(next..).ok_or_else(invalid)?;
    }
}
