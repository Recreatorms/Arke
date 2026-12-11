//! A short-lived instance of the same exe owns the Windows handlers. Only data and
//! user actions cross the pipes. Closing Properties closes stdin; the main UI never waits
//! for COM or for a device driver to release a page.
use super::{property_model, property_sheet::Sheet};
use crate::{
    properties::{
        PropertyPage,
        page_content::{Interaction, Row, Section},
    },
    shell::WindowRef,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::{
        Ole::{OleInitialize, OleUninitialize},
        Threading::GetCurrentThreadId,
    },
    UI::WindowsAndMessaging::*,
};

pub(crate) const ARG: &str = "--properties-host";
#[derive(Serialize, Deserialize, Debug)]
pub(crate) enum Event {
    ShellPages(Vec<PropertyPage>),
    Content(PropertyPage, Vec<Section>),
    Failed(Option<PropertyPage>, String),
    Dirty(bool),
    Applied(bool),
    ActionDone,
}
#[derive(Serialize, Deserialize)]
enum Request {
    Language(String),
    Page(Option<PropertyPage>),
    Act(PropertyPage, Interaction),
    Apply,
}

pub(crate) struct Host {
    tx: flume::Sender<Request>,
    pid: Arc<AtomicU32>,
    pressing: Arc<AtomicBool>,
    last: Cell<Option<PropertyPage>>,
    language: RefCell<String>,
}

fn write_line(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

impl Host {
    pub(crate) fn new(
        owner: WindowRef,
        path: PathBuf,
        kind: &'static str,
        notify: impl Fn(Event) + Send + 'static,
    ) -> Self {
        let (tx, rx) = flume::unbounded::<Request>();
        let pid = Arc::new(AtomicU32::new(0));
        let child_pid = pid.clone();
        let pressing = Arc::new(AtomicBool::new(false));
        let busy = pressing.clone();
        let language = rust_i18n::locale().to_string();
        let initial_language = language.clone();
        crate::explorer::spawn_thread("properties-host", move || {
            let run = || -> io::Result<()> {
                let exe = std::env::current_exe()?;
                #[cfg(test)]
                let exe = std::env::var_os("ARKE_PROPERTIES_TEST_BINARY")
                    .map(PathBuf::from)
                    .unwrap_or(exe);
                let mut child = Command::new(exe)
                    .arg(ARG)
                    .arg(kind)
                    .arg(owner.raw().to_string())
                    .arg(path)
                    .arg(initial_language)
                    .creation_flags(0x08000000)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()?;
                child_pid.store(child.id(), Ordering::Release);
                let mut input = child.stdin.take().unwrap();
                let output = child.stdout.take().unwrap();
                crate::explorer::spawn_thread("properties-requests", move || {
                    for command in rx {
                        if write_line(&mut input, &command).is_err() {
                            break;
                        }
                    }
                });
                for line in BufReader::new(output).lines() {
                    let event = serde_json::from_str(&line?)?;
                    if matches!(event, Event::ActionDone) {
                        busy.store(false, Ordering::Release);
                    }
                    notify(event);
                }
                let status = child.wait()?;
                child_pid.store(0, Ordering::Release);
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(status.to_string()))
                }
            };
            if let Err(e) = run() {
                notify(Event::Failed(None, e.to_string()));
            }
        });
        Self {
            tx,
            pid,
            pressing,
            last: Cell::new(None),
            language: RefCell::new(language),
        }
    }
    pub(crate) fn sync_language(&self) -> bool {
        let lang = rust_i18n::locale();
        if self.language.borrow().as_str() == &*lang {
            return false;
        }
        self.language.replace(lang.to_string());
        let _ = self.tx.send(Request::Language(lang.to_string()));
        true
    }
    pub(crate) fn select(&self, page: Option<PropertyPage>) {
        if self.last.replace(page) != page {
            let _ = self.tx.send(Request::Page(page));
        }
    }
    pub(crate) fn act(&self, page: PropertyPage, action: Interaction) {
        if matches!(action, Interaction::Press(_)) && self.pressing.swap(true, Ordering::AcqRel) {
            return;
        }
        let pid = self.pid.load(Ordering::Acquire);
        if pid != 0 {
            unsafe {
                let _ = AllowSetForegroundWindow(pid);
            }
        }
        let _ = self.tx.send(Request::Act(page, action));
    }
    pub(crate) fn apply(&self) {
        let _ = self.tx.send(Request::Apply);
    }
}

pub(crate) fn serve() -> ExitCode {
    let mut args = std::env::args_os().skip(2);
    let Some(kind) = args.next() else {
        return ExitCode::FAILURE;
    };
    let Some(owner) = args.next().and_then(|v| v.to_str()?.parse::<isize>().ok()) else {
        return ExitCode::FAILURE;
    };
    let Some(path) = args.next() else {
        return ExitCode::FAILURE;
    };
    if kind != "drive" && kind != "folder" && kind != "file" {
        return ExitCode::FAILURE;
    }
    let path = PathBuf::from(path);
    let lang = args
        .next()
        .and_then(|v| v.into_string().ok())
        .unwrap_or_else(crate::platform::sys::ui_locale);
    set_language(&lang);
    unsafe {
        if OleInitialize(None).is_err() {
            return ExitCode::FAILURE;
        }
        let result = match Sheet::new(&path, kind.to_str().unwrap(), HWND(owner as *mut _)) {
            Ok(sheet) => serve_requests(sheet, HWND(owner as *mut _), &path),
            // Metadata comes from the property store, independently of optional shell pages.
            Err(_) if arke_core::net::is_wsl(&path) => serve_wsl_metadata(&path),
            Err(e) => write_line(&mut io::stdout(), &Event::Failed(None, e.to_string())),
        };
        OleUninitialize();
        if result.is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

fn set_language(lang: &str) {
    rust_i18n::set_locale(lang);
    use windows::Win32::Globalization::{MUI_LANGUAGE_NAME, SetThreadPreferredUILanguages};
    let mut names: Vec<_> = lang.encode_utf16().collect();
    names.extend([0, 0]);
    unsafe {
        let _ = SetThreadPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            windows::core::PCWSTR(names.as_ptr()),
            None,
        );
    }
}
fn details(path: &std::path::Path) -> Event {
    match super::file_details::read(path) {
        Ok(rows) => Event::Content(
            PropertyPage::Details,
            vec![Section {
                title: rust_i18n::t!("props.details").into_owned(),
                rows,
            }],
        ),
        Err(e) => Event::Failed(Some(PropertyPage::Details), e.to_string()),
    }
}

fn serve_wsl_metadata(path: &std::path::Path) -> io::Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        match serde_json::from_str::<Request>(&line?)? {
            Request::Language(lang) => set_language(&lang),
            Request::Page(Some(PropertyPage::Details)) => write_line(&mut output, &details(path))?,
            _ => {}
        }
    }
    Ok(())
}

fn serve_requests(mut sheet: Sheet, owner: HWND, path: &std::path::Path) -> io::Result<()> {
    let mut msg = MSG::default();
    let tid = unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    let (tx, rx) = flume::unbounded();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(command) = serde_json::from_str::<Request>(&line) else {
                break;
            };
            if tx.send(command).is_err() {
                break;
            }
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
        drop(tx);
        // Closing the Arke window also cancels a secondary modal dialog still owned by
        // this helper. Its nested message loop then returns and the STA can exit.
        unsafe extern "system" fn close_owned(h: HWND, _: LPARAM) -> windows::core::BOOL {
            unsafe {
                if IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).is_ok() {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            true.into()
        }
        unsafe {
            let _ = EnumThreadWindows(tid, Some(close_owned), LPARAM(0));
            let _ = PostThreadMessageW(tid, WM_APP, WPARAM(0), LPARAM(0));
        }
    });
    let _dialogs = SecondaryDialogs::watch(owner);
    let mut active = None;
    let mut previous = None;
    let mut extra = None;
    let mut dirty = false;
    let mut output = io::stdout().lock();
    let mut refresh_at = std::time::Instant::now();
    write_line(&mut output, &Event::ShellPages(sheet.available_pages()))?;
    loop {
        let mut changed = false;
        for cmd in rx.try_iter() {
            changed = true;
            match cmd {
                Request::Language(lang) => {
                    set_language(&lang);
                    extra = None;
                    previous = None;
                }
                Request::Page(next) => {
                    if next == Some(PropertyPage::Details)
                        && !sheet.available_pages().contains(&PropertyPage::Details)
                    {
                        active = None;
                        write_line(&mut output, &details(path))?;
                        continue;
                    }
                    active = next;
                    previous = None;
                    if let Some(page) = active
                        && let Err(e) = sheet.select(page)
                    {
                        write_line(&mut output, &Event::Failed(active, e.to_string()))?;
                        active = None;
                    }
                }
                Request::Act(page, action) => {
                    if active == Some(page)
                        && !(matches!(action, Interaction::Press(_))
                            && sheet.activate_existing_dialog())
                    {
                        sheet.position_dialogs(owner);
                        if page == PropertyPage::Security
                            && matches!(action, Interaction::Press(1005))
                        {
                            match sheet.advanced_security_button() {
                                Ok(button) => unsafe {
                                    SendMessageW(
                                        button,
                                        windows::Win32::UI::WindowsAndMessaging::BM_CLICK,
                                        None,
                                        None,
                                    );
                                },
                                Err(e) => write_line(
                                    &mut output,
                                    &Event::Failed(Some(page), e.to_string()),
                                )?,
                            }
                        } else {
                            property_model::act(sheet.current(), page, &action);
                            if page == PropertyPage::Details {
                                extra = None;
                            }
                        }
                    }
                    if matches!(action, Interaction::Press(_)) {
                        write_line(&mut output, &Event::ActionDone)?;
                    }
                }
                Request::Apply => write_line(&mut output, &Event::Applied(sheet.apply()))?,
            }
        }
        if rx.is_disconnected() {
            break;
        }
        if let Some(page) = active
            && (changed || std::time::Instant::now() >= refresh_at)
        {
            refresh_at = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut sections = property_model::read(sheet.current(), page, path.parent().is_none());
            if page == PropertyPage::Details {
                let primary: std::collections::BTreeSet<_> = sections
                    .iter()
                    .flat_map(|s| &s.rows)
                    .filter_map(|row| match row {
                        Row::Field(key, _) => Some(key.to_lowercase()),
                        _ => None,
                    })
                    .collect();
                let rows: Vec<_> = extra.get_or_insert_with(|| super::file_details::read(path).unwrap_or_default())
                    .iter().filter(|row| matches!(row, Row::Field(key,_) if !primary.contains(&key.to_lowercase()))).cloned().collect();
                if !rows.is_empty() {
                    sections.push(Section {
                        title: rust_i18n::t!("props.additional").into_owned(),
                        rows,
                    });
                }
            }
            if previous.as_ref() != Some(&sections) {
                write_line(&mut output, &Event::Content(page, sections.clone()))?;
                previous = Some(sections);
            }
        }
        if sheet.dirty() != dirty {
            dirty = !dirty;
            write_line(&mut output, &Event::Dirty(dirty))?;
        }
        // Shell lists populate asynchronously. Coalesce messages before publishing their next state.
        unsafe {
            let timeout = if active.is_some() {
                refresh_at
                    .saturating_duration_since(std::time::Instant::now())
                    .as_millis() as u32
            } else {
                u32::MAX
            };
            let _ = MsgWaitForMultipleObjectsEx(None, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}
// Only dialogs in this helper can be reported by this subscription. Windows-owned
// editors keep their native controls and nested dialogs keep their original owners.
struct SecondaryDialogs(windows::Win32::UI::Accessibility::HWINEVENTHOOK);
thread_local! { static PROPERTIES_WINDOW: Cell<isize> = const { Cell::new(0) }; }
impl SecondaryDialogs {
    fn watch(owner: HWND) -> Self {
        use windows::Win32::{
            System::Threading::GetCurrentProcessId, UI::Accessibility::SetWinEventHook,
        };
        PROPERTIES_WINDOW.set(owner.0 as isize);
        Self(unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(Self::shown),
                GetCurrentProcessId(),
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
    unsafe extern "system" fn shown(
        _: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
        _: u32,
        hwnd: HWND,
        object: i32,
        child: i32,
        _: u32,
        _: u32,
    ) {
        let owner = HWND(PROPERTIES_WINDOW.get() as *mut _);
        if object != OBJID_WINDOW.0 || child != 0 || owner.0.is_null() {
            return;
        }
        unsafe {
            if GetAncestor(hwnd, GA_ROOT) != hwnd
                || !IsWindowVisible(hwnd).as_bool()
                || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0
            {
                return;
            }
            let mut class = [0u16; 80];
            let n = GetClassNameW(hwnd, &mut class);
            if String::from_utf16_lossy(&class[..n as usize]) != "#32770" {
                return;
            }
            if GetWindow(hwnd, GW_OWNER).is_err() {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            }
            let foreground = GetForegroundWindow();
            let mut active = foreground;
            while active != owner {
                let Ok(next) = GetWindow(active, GW_OWNER) else {
                    return;
                };
                active = next;
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
impl Drop for SecondaryDialogs {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(self.0);
            }
        }
        PROPERTIES_WINDOW.set(0);
    }
}
