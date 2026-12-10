//! The elevated helper lists one local directory and returns its entries to the existing pane.
use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use arke_core::{Entry, EntryKind, Fs};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
    ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_INBOUND, ReadFile,
    SECURITY_IDENTIFICATION,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
};
use windows::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{Owned, PCWSTR};

pub(crate) const ARG: &str = "--admin-folder-list";
const MAX_ROWS: usize = 250_000;
const MAX_PAYLOAD: usize = 64 << 20;
static NEXT_PIPE: AtomicU32 = AtomicU32::new(0);

#[derive(Serialize, Deserialize)]
struct Row {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    attributes: u32,
}

fn local_directory(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !path.as_os_str().to_string_lossy().contains('"')
        && !super::is_network_path(path)
}

fn pipe_name(owner: u32, request: u32) -> String {
    format!(r"\\.\pipe\Arke.FolderList.{owner}.{request}")
}

const MAX_CACHED_FOLDERS: usize = 16;

type CachedFolders = VecDeque<(PathBuf, Arc<Vec<Entry>>)>;

#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<parking_lot::Mutex<CachedFolders>>);

impl Cache {
    pub(crate) fn get(&self, path: &Path) -> Option<arke_core::service::VirtualListing> {
        let mut cache = self.0.lock();
        let index = cache.iter().position(|(key, _)| key == path)?;
        let cached = cache.remove(index)?;
        let entries = Arc::clone(&cached.1);
        cache.push_back(cached);
        drop(cache);
        Some(Box::new(move |_| Ok(iter(entries))))
    }

    pub(crate) fn request(
        &self,
        path: &Path,
        cancel: &AtomicBool,
    ) -> io::Result<arke_core::fs::DirIter> {
        let entries = Arc::new(read(path, cancel)?);
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut cache = self.0.lock();
        cache.retain(|(key, _)| key != path);
        let mut rows: usize = cache.iter().map(|(_, rows)| rows.len()).sum();
        while cache.len() >= MAX_CACHED_FOLDERS || rows + entries.len() > MAX_ROWS {
            let Some((_, removed)) = cache.pop_front() else {
                break;
            };
            rows -= removed.len();
        }
        cache.push_back((path.to_owned(), Arc::clone(&entries)));
        drop(cache);
        Ok(iter(entries))
    }
}

fn iter(entries: Arc<Vec<Entry>>) -> arke_core::fs::DirIter {
    Box::new((0..entries.len()).map(move |index| Ok(entries[index].clone())))
}

fn read(path: &Path, cancel: &AtomicBool) -> io::Result<Vec<Entry>> {
    if !local_directory(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let owner = std::process::id();
    let request = NEXT_PIPE.fetch_add(1, Ordering::Relaxed);
    let name = super::wide(pipe_name(owner, request));
    // SAFETY: the name is live and terminated. First-instance and local-only flags
    // prevent attaching to a pipe already created by another process or a remote client.
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            64 * 1024,
            0,
            None,
        )
    };
    if pipe.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Win32 returned a new owned handle.
    let pipe = unsafe { Owned::new(pipe) };
    let args = [
        PathBuf::from(ARG),
        PathBuf::from(owner.to_string()),
        PathBuf::from(request.to_string()),
        path.to_owned(),
    ];
    let exe = super::wide(std::env::current_exe()?.as_os_str());
    let args = super::wide(super::program_drop::arguments(&args));
    let verb = super::wide("runas");
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>()).unwrap_or_default(),
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: this listing runs on a dedicated worker and COM is balanced below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // SAFETY: the pointed-to strings and structure live until ShellExecuteExW returns.
    let started = unsafe { ShellExecuteExW(&raw mut launch) };
    if com.is_ok() {
        // SAFETY: this pairs with the initialization on the same thread.
        unsafe { CoUninitialize() };
    }
    if let Err(error) = started {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        return Err(io::Error::other(error));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS transfers the handle to this caller.
    let helper = unsafe { Owned::new(launch.hProcess) };
    if helper.is_invalid() {
        return Err(io::Error::other("Missing admin helper process handle"));
    }
    let data = receive(*pipe, *helper, cancel)?;
    let result: Result<Vec<Row>, String> = serde_json::from_slice(&data)?;
    let rows = result.map_err(io::Error::other)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let kind = if row.link {
                EntryKind::Link { is_dir: row.dir }
            } else if row.dir {
                EntryKind::Dir
            } else {
                EntryKind::File
            };
            let mut entry = Entry::new(row.name, kind, row.size, row.modified, row.attributes);
            entry.created = row.created;
            entry
        })
        .collect())
}

fn receive(pipe: HANDLE, helper: HANDLE, cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    // SAFETY: both handles remain owned by the caller for the duration.
    let child = unsafe { GetProcessId(helper) };
    let deadline = Instant::now() + Duration::from_secs(30);
    let wait = || {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // SAFETY: the live helper handle is queried without blocking.
        if Instant::now() >= deadline || unsafe { WaitForSingleObject(helper, 0) } == WAIT_OBJECT_0
        {
            return Err(io::Error::other(
                "Administrator listing stopped before responding",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    };
    loop {
        // SAFETY: this is a synchronous nonblocking pipe and needs no overlapped structure.
        match unsafe { ConnectNamedPipe(pipe, None) } {
            Ok(()) => break,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
            Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => wait()?,
            Err(e) => return Err(io::Error::other(e)),
        }
    }
    let mut peer = 0;
    // SAFETY: the connected pipe and output variable are valid.
    unsafe { GetNamedPipeClientProcessId(pipe, &raw mut peer) }.map_err(io::Error::other)?;
    if child == 0 || peer != child {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut data = Vec::new();
    let mut block = vec![0u8; 65536];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut count = 0;
        // SAFETY: the buffer lives for this synchronous read.
        match unsafe { ReadFile(pipe, Some(&mut block), Some(&raw mut count), None) } {
            Ok(()) if count > 0 => data.extend_from_slice(&block[..count as usize]),
            Ok(()) => wait()?,
            Err(e)
                if [ERROR_NO_DATA, ERROR_PIPE_LISTENING]
                    .iter()
                    .any(|c| e.code() == c.to_hresult()) =>
            {
                wait()?;
            }
            Err(e)
                if [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED]
                    .iter()
                    .any(|c| e.code() == c.to_hresult()) =>
            {
                break;
            }
            Err(e) => return Err(io::Error::other(e)),
        }
        if data.len() > MAX_PAYLOAD {
            return Err(io::Error::other(
                "Administrator listing exceeds the size limit",
            ));
        }
        if let Some(size) = data
            .get(..4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
        {
            if size as usize > MAX_PAYLOAD - 4 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if data.len() >= size as usize + 4 {
                data.drain(..4);
                if data.len() != size as usize {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(data);
            }
        }
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

pub(crate) fn serve(owner: u32, request: u32, path: &Path) -> io::Result<()> {
    if !local_directory(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Identification lets the server distinguish the caller, but does not let the
    // unelevated server impersonate the privileged helper.
    let mut pipe = std::fs::OpenOptions::new()
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(pipe_name(owner, request))?;
    let handle = HANDLE(pipe.as_raw_handle());
    let mut server = 0;
    // SAFETY: the file owns a valid pipe handle and the out parameter is live.
    unsafe { GetNamedPipeServerProcessId(handle, &raw mut server) }.map_err(io::Error::other)?;
    if owner == 0 || server != owner {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let result = rows(path).map_err(|error| error.to_string());
    let bytes = serde_json::to_vec(&result)?;
    if bytes.len() > MAX_PAYLOAD - 4 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    pipe.write_all(&(bytes.len() as u32).to_le_bytes())?;
    pipe.write_all(&bytes)?;
    // SAFETY: the handle remains open until the caller consumes the last bytes.
    unsafe { FlushFileBuffers(handle) }.map_err(io::Error::other)
}

fn rows(path: &Path) -> io::Result<Vec<Row>> {
    arke_core::RealFs
        .read_dir(path)?
        .take(MAX_ROWS + 1)
        .enumerate()
        .map(|(index, entry)| {
            if index == MAX_ROWS {
                return Err(io::Error::other(
                    "Administrator directory has too many entries",
                ));
            }
            let entry = entry?;
            Ok(Row {
                dir: entry.is_dir_like(),
                link: matches!(entry.kind, EntryKind::Link { .. }),
                name: entry.name.to_string(),
                size: entry.size,
                modified: entry.modified,
                created: entry.created,
                attributes: entry.attributes,
            })
        })
        .collect()
}
