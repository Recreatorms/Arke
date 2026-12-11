//! An approved read-only session for a local folder and its descendants.
mod scope;

use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use arke_core::{Entry, EntryKind};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, WriteFile,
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
use windows::core::PCWSTR;

pub(crate) const ARG: &str = "--admin-folder-list";
const MAX_ROWS: usize = 250_000;
const MAX_PAYLOAD: usize = 64 << 20;
const MAX_PATH_BYTES: usize = 64 * 1024 - 4;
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

#[derive(Clone, Default)]
pub(crate) struct Sessions(Arc<SessionList>);

#[derive(Default)]
struct SessionList {
    active: parking_lot::Mutex<Vec<Arc<Session>>>,
    approval: parking_lot::Mutex<()>,
}

impl gpui::Global for Sessions {}

impl Sessions {
    pub(crate) fn global(cx: &mut gpui::App) -> Self {
        cx.default_global::<Self>().clone()
    }

    pub(crate) fn get(&self, path: &Path) -> Option<arke_core::service::VirtualListing> {
        let session = self
            .0
            .active
            .lock()
            .iter()
            .filter(|s| s.live.load(Ordering::Acquire) && path.starts_with(&s.root))
            .max_by_key(|s| s.root.components().count())
            .cloned()?;
        let relative = path.strip_prefix(&session.root).ok()?.to_path_buf();
        Some(Box::new(move |cancel| session.list(&relative, cancel)))
    }

    pub(crate) fn request(
        &self,
        path: &Path,
        cancel: &AtomicBool,
    ) -> io::Result<arke_core::fs::DirIter> {
        let _approval = self.0.approval.lock();
        check_cancel(cancel)?;
        // Another tab can have obtained permission while this request was waiting to start.
        if let Some(list) = self.get(path) {
            match list(cancel) {
                Ok(entries) => return Ok(entries),
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => (),
                Err(error) => return Err(error),
            }
        }
        check_cancel(cancel)?;
        let session = Arc::new(Session {
            root: path.to_owned(),
            connection: parking_lot::Mutex::new(Some(connect(path, cancel)?)),
            live: AtomicBool::new(true),
        });
        let entries = session.list(Path::new(""), cancel)?;
        let mut active = self.0.active.lock();
        active.retain(|s| s.live.load(Ordering::Acquire));
        active.push(session);
        Ok(entries)
    }
}

struct Session {
    root: PathBuf,
    connection: parking_lot::Mutex<Option<Connection>>,
    live: AtomicBool,
}

impl Session {
    fn list(&self, path: &Path, cancel: &AtomicBool) -> io::Result<arke_core::fs::DirIter> {
        let mut connection = self.connection.lock();
        check_cancel(cancel)?;
        let result = connection
            .as_ref()
            .ok_or(io::ErrorKind::PermissionDenied)?
            .list(path);
        let listing = match result {
            Ok(listing) => listing,
            Err(error) => {
                self.live.store(false, Ordering::Release);
                connection.take();
                log::warn!("administrator folder session ended: {error}");
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        };
        drop(connection);
        check_cancel(cancel)?;
        let rows = listing.map_err(io::Error::from_raw_os_error)?;
        Ok(Box::new(rows.into_iter().map(|row| {
            let kind = if row.link {
                EntryKind::Link { is_dir: row.dir }
            } else if row.dir {
                EntryKind::Dir
            } else {
                EntryKind::File
            };
            let mut entry = Entry::new(row.name, kind, row.size, row.modified, row.attributes);
            entry.created = row.created;
            Ok(entry)
        })))
    }
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

struct Connection {
    pipe: OwnedHandle,
    helper: OwnedHandle,
}

fn connect(path: &Path, cancel: &AtomicBool) -> io::Result<Connection> {
    if !local_directory(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_cancel(cancel)?;
    let owner = std::process::id();
    let request = NEXT_PIPE.fetch_add(1, Ordering::Relaxed);
    let pipe = server_pipe(owner, request)?;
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
    if launch.hProcess.is_invalid() {
        return Err(io::Error::other("Missing admin helper process handle"));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS transfers the handle to this caller.
    let helper = unsafe { OwnedHandle::from_raw_handle(launch.hProcess.0) };
    let connection = Connection { pipe, helper };
    connection.authenticate(cancel)?;
    Ok(connection)
}

fn server_pipe(owner: u32, request: u32) -> io::Result<OwnedHandle> {
    let name = super::wide(pipe_name(owner, request));
    // SAFETY: the name is live and terminated. First-instance and local-only flags
    // prevent attaching to a pipe already created by another process or a remote client.
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            None,
        )
    };
    if pipe.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Win32 returned a new owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe.0) })
}

impl Connection {
    fn wait(&self, deadline: Instant) -> io::Result<()> {
        // SAFETY: the process handle is owned for the duration of this call.
        if Instant::now() >= deadline
            || unsafe { WaitForSingleObject(HANDLE(self.helper.as_raw_handle()), 0) }
                == WAIT_OBJECT_0
        {
            return Err(io::Error::other(
                "Administrator listing stopped before responding",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn authenticate(&self, cancel: &AtomicBool) -> io::Result<()> {
        let pipe = HANDLE(self.pipe.as_raw_handle());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            check_cancel(cancel)?;
            // SAFETY: this is a synchronous nonblocking pipe.
            match unsafe { ConnectNamedPipe(pipe, None) } {
                Ok(()) => break,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => self.wait(deadline)?,
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        let mut peer = 0;
        // SAFETY: the connected pipe and output variable are live.
        unsafe { GetNamedPipeClientProcessId(pipe, &raw mut peer) }.map_err(io::Error::other)?;
        // SAFETY: the process handle belongs to the helper ShellExecuteExW launched.
        let child = unsafe { GetProcessId(HANDLE(self.helper.as_raw_handle())) };
        if peer == 0 || peer != child {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn list(&self, path: &Path) -> io::Result<Result<Vec<Row>, i32>> {
        let mut frame = vec![0; 4];
        frame.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
        let len = frame.len() - 4;
        if len > MAX_PATH_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        frame[..4].copy_from_slice(&(len as u32).to_le_bytes());
        let pipe = HANDLE(self.pipe.as_raw_handle());
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut rest = frame.as_slice();
        while !rest.is_empty() {
            let mut count = 0;
            // SAFETY: the input lives through this synchronous write.
            unsafe { WriteFile(pipe, Some(rest), Some(&raw mut count), None) }
                .map_err(io::Error::other)?;
            if count == 0 {
                self.wait(deadline)?;
            }
            rest = &rest[count as usize..];
        }
        // Finish the exchange even if navigation has moved on, so the next request reads its own reply.
        let mut size = [0; 4];
        self.read_exact(&mut size, deadline)?;
        let len = u32::from_le_bytes(size) as usize;
        if len > MAX_PAYLOAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; len];
        self.read_exact(&mut bytes, deadline)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn read_exact(&self, mut rest: &mut [u8], deadline: Instant) -> io::Result<()> {
        let pipe = HANDLE(self.pipe.as_raw_handle());
        while !rest.is_empty() {
            let mut count = 0;
            // SAFETY: the output lives through this synchronous read.
            match unsafe { ReadFile(pipe, Some(rest), Some(&raw mut count), None) } {
                Ok(()) if count > 0 => rest = &mut rest[count as usize..],
                Ok(()) => self.wait(deadline)?,
                Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => self.wait(deadline)?,
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        Ok(())
    }
}

pub(crate) fn serve(owner: u32, request: u32, path: &Path) -> io::Result<()> {
    if !local_directory(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Identification lets the server distinguish the caller, but does not let the
    // unelevated server impersonate the privileged helper.
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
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
    let root = scope::Root::open(path);
    loop {
        let mut size = [0; 4];
        if let Err(error) = pipe.read_exact(&mut size) {
            return if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
            ) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let len = u32::from_le_bytes(size) as usize;
        if len > MAX_PATH_BYTES || len % 2 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; len];
        pipe.read_exact(&mut bytes)?;
        let wide: Vec<_> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        let relative = std::ffi::OsString::from_wide(&wide);
        let result = root.as_ref().map_err(error_code).and_then(|root| {
            root.list(Path::new(&relative))
                .map_err(|error| error_code(&error))
        });
        let mut bytes = serde_json::to_vec(&result)?;
        if bytes.len() > MAX_PAYLOAD {
            bytes = serde_json::to_vec(&Err::<Vec<Row>, _>(
                windows::Win32::Foundation::ERROR_FILE_TOO_LARGE.0 as i32,
            ))?;
        }
        pipe.write_all(&(bytes.len() as u32).to_le_bytes())?;
        pipe.write_all(&bytes)?;
    }
}

fn error_code(error: &io::Error) -> i32 {
    error
        .raw_os_error()
        .unwrap_or(windows::Win32::Foundation::ERROR_GEN_FAILURE.0 as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::{io::AsHandle, process::CommandExt};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn admin_folder_session_reuses_one_helper_for_fresh_lists_and_rejects_escape() {
        const ROOT: &str = "ARKE_TEST_APPROVED_FOLDER";
        const PIPE: &str = "ARKE_TEST_APPROVED_FOLDER_PIPE";
        if let Some(root) = std::env::var_os(ROOT) {
            let pipe = std::env::var(PIPE).unwrap();
            let (owner, request) = pipe.split_once('.').unwrap();
            serve(
                owner.parse().unwrap(),
                request.parse().unwrap(),
                Path::new(&root),
            )
            .unwrap();
            return;
        }
        let target = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target");
        let scratch = tempfile::tempdir_in(target).unwrap();
        let root = scratch.path().join("approved");
        let sibling = scratch.path().join("outside");
        let child_path = root.join("вложенная папка").join("inner");
        std::fs::create_dir_all(&child_path).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(child_path.join("first.txt"), b"data").unwrap();
        let owner = std::process::id();
        let request = NEXT_PIPE.fetch_add(1, Ordering::Relaxed);
        let pipe = server_pipe(owner, request).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::windows::admin_listing::tests::admin_folder_session_reuses_one_helper_for_fresh_lists_and_rejects_escape"])
            .env(ROOT, &root)
            .env(PIPE, format!("{owner}.{request}"))
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn().unwrap();
        let cancel = AtomicBool::new(false);
        let connection = Connection {
            pipe,
            helper: child.as_handle().try_clone_to_owned().unwrap(),
        };
        connection.authenticate(&cancel).unwrap();
        for path in [
            Path::new(r"..\outside"),
            sibling.as_path(),
            Path::new(r"вложенная папка\..\..\outside"),
        ] {
            assert_eq!(connection.list(path).unwrap().err(), Some(5));
        }
        let session = Arc::new(Session {
            root: root.clone(),
            connection: parking_lot::Mutex::new(Some(connection)),
            live: AtomicBool::new(true),
        });
        let sessions = Sessions::default();
        sessions.0.active.lock().push(session);
        assert!(sessions.get(&sibling).is_none());
        let names = |path: &Path| {
            let iter = sessions.get(path).unwrap()(&cancel).unwrap();
            iter.map(|entry| entry.unwrap().name.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&root), ["вложенная папка"]);
        assert_eq!(names(&child_path), ["first.txt"]);
        std::fs::write(child_path.join("second.txt"), b"data").unwrap();
        assert!(names(&child_path).iter().any(|name| name == "second.txt"));
        assert_eq!(names(&root), ["вложенная папка"]);
        let link = root.join("junction");
        std::fs::create_dir(sibling.join("nested")).unwrap();
        let junction = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:ARKE_TEST_LINK -Target $env:ARKE_TEST_LINK_TARGET | Out-Null"])
            .env("ARKE_TEST_LINK", &link)
            .env("ARKE_TEST_LINK_TARGET", &sibling)
            .creation_flags(CREATE_NO_WINDOW.0)
            .status().unwrap();
        assert!(junction.success());
        for path in [link.clone(), link.join("nested")] {
            let result = sessions.get(&path).unwrap()(&cancel);
            assert_eq!(
                result.err().unwrap().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert!(child.try_wait().unwrap().is_none());
        drop(sessions);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= deadline {
                // This is the fixture process owned by the test.
                let _ = child.kill();
                panic!("the helper outlived its client connection");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
