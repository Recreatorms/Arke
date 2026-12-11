//! Recognizes owned Windows file and folder dialogs and keeps their result channel alive.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetMonitorInfoW, GetWindowRgnBox, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow, NULLREGION, RGN_ERROR, SetWindowRgn,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, HWINEVENTHOOK, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationInvokePattern, IUIAutomationValuePattern, SetWinEventHook, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
    UIA_InvokePatternId, UIA_ValuePatternId, UnhookWinEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, Interface as _, w};

use super::{FileType, Mode, OpenDialog};
use crate::shell::WindowRef;

const FILE_NAME_ID: i32 = 0x47c;
const LEGACY_NAME_ID: i32 = 0x480;
const FILE_TYPE_ID: i32 = 0x470;
const OPEN_ID: i32 = 1;
#[cfg(test)]
mod windows_test;
const MARKER: windows::core::PCWSTR = w!("Arke.OpenDialog.Hidden.1");
const CLOAKED: usize = 1;
const HIDDEN: usize = 2;
const CLIPPED: usize = 3;
const TRANSPARENT: usize = 4;

thread_local! {
    static WINDOWS: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Dialog {
    hwnd: isize,
    owner: isize,
    thread: u32,
    process: u32,
}

impl Dialog {
    #[cfg(test)]
    pub(super) const fn test_dialog() -> Self {
        Self {
            hwnd: 0,
            owner: 0,
            thread: 0,
            process: 0,
        }
    }

    fn hwnd(self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    pub(super) const fn thread(self) -> u32 {
        self.thread
    }

    fn identify(hwnd: HWND) -> Option<Self> {
        if !has_class(hwnd, "#32770") {
            return None;
        }
        let mut process = 0;
        // SAFETY: only reads the window's identity and its owner.
        let (thread, owner) = unsafe {
            let thread = GetWindowThreadProcessId(hwnd, Some(&raw mut process));
            let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
            (thread, owner)
        };
        (thread != 0 && process != 0 && process != std::process::id()).then_some(Self {
            hwnd: hwnd.0 as isize,
            owner: owner.0 as isize,
            thread,
            process,
        })
    }

    pub(super) fn alive(self) -> bool {
        Self::identify(self.hwnd())
            .is_some_and(|found| self.thread == found.thread && self.process == found.process)
    }

    pub(super) fn foreground(self) -> bool {
        // SAFETY: only queries the foreground HWND.
        self.matches_foreground(unsafe { GetForegroundWindow() })
    }

    fn matches_foreground(self, front: HWND) -> bool {
        if front.is_invalid() {
            return false;
        }
        let raw = front.0 as isize;
        if raw == self.hwnd || raw == self.owner {
            return true;
        }
        // SAFETY: this reads the owner chain. An invalid or destroyed owner cannot match.
        self.owner != 0 && unsafe { GetAncestor(HWND(self.owner as *mut _), GA_ROOTOWNER) } == front
    }

    fn visible(self) -> bool {
        // SAFETY: this reads the show state, which the clipping region leaves unchanged.
        unsafe { IsWindowVisible(self.hwnd()) }.as_bool()
    }

    fn caller(self, previous_foreground: HWND) -> Option<Caller> {
        let mut owner = HWND(self.owner as *mut _);
        while !owner.is_invalid() {
            if let Some(window) = Caller::read(owner) {
                return Some(window);
            }
            // SAFETY: this reads the next window in the native dialog's owner chain.
            owner = unsafe { GetWindow(owner, GW_OWNER) }.unwrap_or_default();
        }
        // An ownerless dialog can only be associated with an observed window of its own process.
        Caller::read(previous_foreground).filter(|window| {
            self.owner == 0 && window.process == self.process && window.hwnd != self.hwnd
        })
    }

    fn replaces(self, previous: Self) -> bool {
        self.hwnd != previous.hwnd
            && self.owner != 0
            && self.owner == previous.owner
            && self.process == previous.process
            && self.thread == previous.thread
    }

    fn raise(self) {
        if self.alive() {
            crate::platform::sys::bring_to_front(WindowRef::from_raw(self.hwnd), Some(self.thread));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Caller {
    hwnd: isize,
    thread: u32,
    process: u32,
}

impl Caller {
    fn read(hwnd: HWND) -> Option<Self> {
        let mut process = 0;
        // SAFETY: only reads the window's visibility and identity.
        let thread = unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, Some(&raw mut process))
        };
        (thread != 0 && process != 0).then_some(Self {
            hwnd: hwnd.0 as isize,
            thread,
            process,
        })
    }

    fn raise(self) {
        crate::platform::windows::bring_to_front_when(
            WindowRef::from_raw(self.hwnd),
            Some(self.thread),
            false,
            move || Self::read(HWND(self.hwnd as *mut _)) == Some(self),
        );
    }
}

pub(super) struct Placement {
    rect: RECT,
    monitor: u64,
    device_width: i32,
}

impl Placement {
    pub(super) fn read(hwnd: HWND) -> Option<Self> {
        let mut rect = RECT::default();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: the window came from Win32 and both output buffers have the documented size.
        unsafe {
            GetWindowRect(hwnd, &raw mut rect).ok()?;
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                return None;
            }
            Some(Self {
                rect,
                monitor: monitor.0 as u64,
                device_width: info.rcMonitor.right - info.rcMonitor.left,
            })
        }
    }

    pub(super) fn window_bounds(self, cx: &gpui::App) -> Option<crate::window_place::Restored> {
        use gpui::{Bounds, DisplayId, WindowBounds, point, px};
        let id = DisplayId::new(self.monitor);
        let display = cx.find_display(id)?;
        let scale = crate::window_place::monitor_scale(
            self.device_width,
            f32::from(display.bounds().size.width),
        )?;
        let work = display.visible_bounds();
        let logical = |value: i32| px(value as f32 / scale);
        let size = crate::window_place::file_dialog_size(Some(work.size));
        let x = logical(self.rect.left)
            .max(work.origin.x)
            .min(work.origin.x + work.size.width - size.width);
        let y = logical(self.rect.top)
            .max(work.origin.y)
            .min(work.origin.y + work.size.height - size.height);
        Some(crate::window_place::Restored {
            bounds: WindowBounds::Windowed(Bounds::new(point(x, y), size)),
            display: Some(id),
        })
    }
}

pub(super) enum Command {
    Ready(Dialog),
    PickerClosed(Dialog, Option<Caller>),
    Open {
        dialog: Dialog,
        path: PathBuf,
        filter: Option<usize>,
        reply: flume::Sender<Result<(), &'static str>>,
    },
    Restore(Dialog),
}

pub(super) enum Event {
    Open(Dialog, Option<Caller>, OpenDialog),
    Activate(Dialog),
    Gone(Dialog, bool),
}

struct Occluded(Dialog);

struct Takeover {
    mode: Mode,
    started: Instant,
    hidden: Occluded,
    ready: bool,
    was_visible: bool,
    requested_activation: bool,
}

impl Takeover {
    fn new(hidden: Occluded, mode: Mode) -> Self {
        Self {
            mode,
            started: Instant::now(),
            hidden,
            ready: false,
            was_visible: false,
            requested_activation: false,
        }
    }

    fn expired(&self) -> bool {
        !(self.ready && self.was_visible) && self.started.elapsed() >= Duration::from_secs(2)
    }

    fn request_activation(&mut self, foreground: HWND, previous: HWND) -> bool {
        let dialog = self.hidden.0;
        if !self.ready
            || !self.was_visible
            || !dialog.matches_foreground(foreground)
            || (self.requested_activation && dialog.matches_foreground(previous))
        {
            return false;
        }
        self.requested_activation = true;
        true
    }
}

impl Occluded {
    fn new(dialog: Dialog) -> Option<Self> {
        let hwnd = dialog.hwnd();
        // SAFETY: the checked HWND is a top-level modal. Only install a region on a window with
        // no existing custom shape. The marker records the change for restart recovery.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if style & WS_EX_LAYERED.0 as isize == 0 {
                SetPropW(hwnd, MARKER, Some(HANDLE(TRANSPARENT as *mut _))).ok()?;
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
                if transparent(hwnd) {
                    return Some(Self(dialog));
                }
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
            }
            let mut rect = RECT::default();
            if GetWindowRgnBox(hwnd, &raw mut rect) == RGN_ERROR {
                SetPropW(hwnd, MARKER, Some(HANDLE(CLIPPED as *mut _))).ok()?;
                if clip(hwnd) {
                    return Some(Self(dialog));
                }
            }
            if SetPropW(hwnd, MARKER, Some(HANDLE(CLOAKED as *mut _))).is_ok()
                && set_cloak(hwnd, true).is_ok()
            {
                return Some(Self(dialog));
            }
            let _ = RemovePropW(hwnd, MARKER);
        }
        None
    }

    fn reapply(&self) {
        let hwnd = self.0.hwnd();
        let mut rect = RECT::default();
        // SAFETY: the original live dialog has already been checked, and we only renew our change.
        unsafe {
            match GetPropW(hwnd, MARKER).0 as usize {
                CLIPPED if GetWindowRgnBox(hwnd, &raw mut rect) != NULLREGION => {
                    clip(hwnd);
                }
                CLOAKED => {
                    let _ = set_cloak(hwnd, true);
                }
                TRANSPARENT => {
                    let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    if style & WS_EX_LAYERED.0 as isize == 0 {
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
                    }
                    transparent(hwnd);
                }
                _ => {}
            }
        }
    }
}

fn transparent(hwnd: HWND) -> bool {
    // SAFETY: the target has WS_EX_LAYERED and the zero opacity applies to the whole window.
    unsafe {
        let mut alpha = u8::MAX;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
        if GetLayeredWindowAttributes(hwnd, None, Some(&raw mut alpha), Some(&raw mut flags))
            .is_ok()
            && alpha == 0
            && flags.contains(LWA_ALPHA)
        {
            return true;
        }
        SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA)
            .is_ok()
    }
}

impl Drop for Occluded {
    fn drop(&mut self) {
        if self.0.alive() {
            restore(self.0.hwnd());
        }
    }
}

fn set_cloak(hwnd: HWND, enabled: bool) -> windows::core::Result<()> {
    let value = i32::from(enabled);
    // SAFETY: the BOOL lives through the call.
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&raw const value).cast(), 4) }
}

fn clip(hwnd: HWND) -> bool {
    // SAFETY: on success Windows owns the empty region, on failure we delete it.
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_invalid() {
            return false;
        }
        if SetWindowRgn(hwnd, Some(region), true) != 0 {
            return true;
        }
        let _ = DeleteObject(region.into());
        false
    }
}

fn restore(hwnd: HWND) {
    // SAFETY: only reverses the action recorded on the original dialog.
    unsafe {
        let marker = GetPropW(hwnd, MARKER).0 as usize;
        let restored = match marker {
            CLOAKED => set_cloak(hwnd, false).is_ok(),
            HIDDEN => ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE).as_bool(),
            CLIPPED => SetWindowRgn(hwnd, None, true) != 0,
            TRANSPARENT => {
                let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
                GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED.0 as isize == 0
            }
            _ => false,
        };
        if restored {
            let _ = RemovePropW(hwnd, MARKER);
        }
    }
}

pub(super) fn restore_leftovers() {
    unsafe extern "system" fn visit(hwnd: HWND, _: LPARAM) -> windows_core::BOOL {
        if has_class(hwnd, "#32770") {
            restore(hwnd);
        }
        true.into()
    }
    // SAFETY: the synchronous callback only checks markers set by this feature.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(0)) };
}

struct Hook(HWINEVENTHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: installed and removed on the same thread.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

unsafe extern "system" fn shown(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() {
        return;
    }
    let candidate = if event == EVENT_OBJECT_CREATE {
        // SAFETY: querying the newly created control and its containing window.
        match unsafe { GetDlgCtrlID(hwnd) } {
            FILE_NAME_ID | LEGACY_NAME_ID | OPEN_ID => unsafe { GetAncestor(hwnd, GA_ROOT) },
            _ => hwnd,
        }
    } else {
        hwnd
    };
    if has_class(candidate, "#32770") {
        WINDOWS.with(|windows| {
            if let Ok(mut windows) = windows.try_borrow_mut() {
                let raw = candidate.0 as isize;
                if !windows.contains(&raw) {
                    windows.push(raw);
                }
            }
        });
    }
}

pub(super) fn watch(
    stop_handle: isize,
    events: flume::Sender<Event>,
    commands: flume::Receiver<Command>,
) {
    let stop = HANDLE(stop_handle as *mut _);
    // SAFETY: the worker owns its COM apartment and all UI Automation objects.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    let automation: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
    if let Some(timed) = automation
        .as_ref()
        .and_then(|automation| automation.cast::<IUIAutomation2>().ok())
    {
        // SAFETY: the provider and these settings belong to this worker.
        unsafe {
            let _ = timed.SetConnectionTimeout(200);
            let _ = timed.SetTransactionTimeout(350);
        }
    }
    watch_windows(stop, &events, &commands, automation.as_ref());
    drop(automation);
    // SAFETY: balances the successful call above.
    unsafe { CoUninitialize() };
}

fn watch_windows(
    stop: HANDLE,
    events: &flume::Sender<Event>,
    commands: &flume::Receiver<Command>,
    automation: Option<&IUIAutomation>,
) {
    let _hooks: Vec<_> = [
        EVENT_OBJECT_CREATE,
        EVENT_OBJECT_SHOW,
        EVENT_SYSTEM_DIALOGSTART,
        EVENT_SYSTEM_FOREGROUND,
    ]
    .into_iter()
    .filter_map(|event| {
        // SAFETY: OUTOFCONTEXT delivers on this worker's message queue. No code is loaded into
        // client processes. The callback never touches GPUI or an accessibility provider.
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(shown),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!hook.is_invalid()).then_some(hook).map(Hook)
    })
    .collect();
    let mut active: Option<Takeover> = None;
    let mut seen: Vec<Dialog> = Vec::new();
    let mut last_attempt = None;
    let mut last_foreground = HWND::default();
    let mut prior_window = HWND::default();
    let mut message = MSG::default();
    while !events.is_disconnected() {
        let timeout = if active.as_ref().is_some_and(|current| !current.ready) {
            8
        } else {
            60
        };
        // SAFETY: the stop handle outlives the worker, and the message buffer is local.
        unsafe {
            if MsgWaitForMultipleObjectsEx(Some(&[stop]), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                == WAIT_OBJECT_0
            {
                break;
            }
            while PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&raw const message);
            }
        }
        while let Ok(command) = commands.try_recv() {
            handle(command, automation, &mut active, events);
        }
        let announced = WINDOWS.with(|windows| std::mem::take(&mut *windows.borrow_mut()));
        // SAFETY: the foreground sample supplements the WinEvent notifications.
        let foreground = unsafe { GetForegroundWindow() };
        let previous_foreground = std::mem::replace(&mut last_foreground, foreground);
        if foreground != previous_foreground && !previous_foreground.is_invalid() {
            prior_window = previous_foreground;
        }
        seen.retain(|dialog| dialog.alive());
        if let Some(current) = &mut active {
            let dialog = current.hidden.0;
            let visible = dialog.visible();
            current.was_visible |= visible;
            let alive = dialog.alive();
            if !alive || current.expired() {
                log::info!(
                    "file dialog: released pending window (frame timeout: {})",
                    current.expired()
                );
                let _ = events.send(Event::Gone(dialog, !alive));
                active = None;
                dialog.raise();
            } else {
                if announced.contains(&dialog.hwnd) {
                    current.hidden.reapply();
                }
                if visible && current.request_activation(foreground, previous_foreground) {
                    let _ = events.send(Event::Activate(dialog));
                }
                // Windows must finish its native Show before Arke takes the foreground.
                // An early, masked dialog still being created is the same pending request.
                if visible || !current.was_visible {
                    continue;
                }
            }
        }
        // Also sample the foreground. This covers apps that post their Show event before controls
        // have been created and systems that reject the event hook.
        for raw in announced.iter().copied().chain([foreground.0 as isize]) {
            let hwnd = HWND(raw as *mut _);
            let Some(dialog) = Dialog::identify(hwnd) else {
                continue;
            };
            let fresh_event = announced.contains(&raw);
            if seen.contains(&dialog)
                || !dialog.matches_foreground(foreground)
                || (!fresh_event && !dialog.visible())
                || active
                    .as_ref()
                    .is_some_and(|current| !dialog.replaces(current.hidden.0))
                || (!fresh_event
                    && last_attempt.is_some_and(|(last, time): (Dialog, Instant)| {
                        last == dialog && time.elapsed() < Duration::from_millis(100)
                    }))
            {
                continue;
            }
            last_attempt = Some((dialog, Instant::now()));
            let controls = Controls::read(hwnd);
            // Before the dialog is shown, recognize it from native controls. Accessibility
            // queries on a partially initialized dialog can wait for the caller's UI thread.
            let accessibility = automation.filter(|_| foreground == hwnd && dialog.visible());
            let Some(mode) = controls
                .mode(hwnd, accessibility)
                .filter(|_| dialog.alive())
            else {
                continue;
            };
            let caller = dialog.caller(prior_window);
            let Some(hidden) = Occluded::new(dialog) else {
                continue;
            };
            let placement = Placement::read(hwnd);
            if let Some(previous) = active.take() {
                let _ = events.send(Event::Gone(previous.hidden.0, false));
            }
            let (types, selected) = if mode == Mode::File {
                controls.types()
            } else {
                (Vec::new(), 0)
            };
            let initial_name = text(controls.edit, 1024)
                .or_else(|| {
                    let edit = uia_input(hwnd, automation)?;
                    // SAFETY: this is the file field rooted at the verified modal.
                    unsafe { edit.CurrentValue() }
                        .ok()
                        .map(|name| name.to_string())
                })
                .unwrap_or_default();
            let initial_folder = start_folder(hwnd, &controls, automation).or_else(|| {
                let path = PathBuf::from(initial_name.trim_matches('"'));
                path.is_absolute()
                    .then(|| path.parent().map(std::path::Path::to_path_buf))
                    .flatten()
            });
            seen.push(dialog);
            active = Some(Takeover::new(hidden, mode));
            if events
                .send(Event::Open(
                    dialog,
                    caller,
                    OpenDialog {
                        mode,
                        types,
                        selected,
                        initial_name,
                        initial_folder,
                        placement,
                    },
                ))
                .is_err()
            {
                return;
            }
            break;
        }
    }
}

fn handle(
    command: Command,
    automation: Option<&IUIAutomation>,
    active: &mut Option<Takeover>,
    events: &flume::Sender<Event>,
) {
    if let Command::PickerClosed(dialog, caller) = command {
        picker_closed(dialog, caller, active);
        return;
    }
    let Some(current) = active.as_mut() else {
        return;
    };
    let dialog = current.hidden.0;
    match command {
        Command::Ready(target) if target == dialog && !current.ready => {
            let alive = dialog.alive();
            if !current.expired() && alive {
                current.ready = true;
            } else {
                *active = None;
                let _ = events.send(Event::Gone(dialog, !alive));
                dialog.raise();
            }
        }
        Command::Open {
            dialog: target,
            path,
            filter,
            reply,
        } if target == dialog && current.ready => {
            match submit(dialog, current.mode, &path, filter, automation) {
                Ok(()) => {
                    if wait_for_close(dialog) {
                        *active = None;
                        let _ = reply.send(Ok(()));
                    } else {
                        let _ = reply.send(Err(selection_rejected(current.mode)));
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            }
        }
        Command::Restore(target) if target == dialog => {
            *active = None;
            dialog.raise();
        }
        _ => {}
    }
}

fn picker_closed(dialog: Dialog, caller: Option<Caller>, active: &mut Option<Takeover>) {
    if let Some(current) = active {
        if current.hidden.0 != dialog {
            return;
        }
        current.ready = true;
        if !cancel_dialog(dialog) {
            log::warn!("file dialog: Windows did not acknowledge cancellation");
            return;
        }
        *active = None;
    } else if dialog.alive() {
        return;
    }
    if let Some(caller) = caller {
        caller.raise();
    }
}

fn cancel_dialog(dialog: Dialog) -> bool {
    if !dialog.alive() {
        return true;
    }
    dismiss_file_error(dialog);
    let hwnd = dialog.hwnd();
    // SAFETY: this sends the Cancel notification only to the verified original dialog.
    if let Ok(button) = unsafe { GetDlgItem(Some(hwnd), IDCANCEL.0) } {
        let command = unsafe {
            PostMessageW(
                Some(hwnd),
                WM_COMMAND,
                WPARAM(IDCANCEL.0 as usize),
                LPARAM(button.0 as isize),
            )
        };
        if command.is_ok() && wait_for_close(dialog) {
            return true;
        }
    }
    if !dialog.alive() {
        return true;
    }
    // SAFETY: WM_CLOSE is the fallback for verified dialogs without an IDCANCEL control.
    let closed = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    closed.is_ok() && wait_for_close(dialog)
}

fn wait_for_close(dialog: Dialog) -> bool {
    let start = Instant::now();
    while dialog.alive() && start.elapsed() < Duration::from_millis(1200) {
        if dismiss_file_error(dialog) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    !dialog.alive()
}

fn dismiss_file_error(dialog: Dialog) -> bool {
    let parent = dialog.hwnd();
    // SAFETY: only look for a standard, owned message with one OK action. Disabling the parent
    // is part of MessageBox's modal behavior, and unrelated application windows are untouched.
    unsafe {
        if GetWindowLongPtrW(parent, GWL_STYLE) & WS_DISABLED.0 as isize == 0 {
            return false;
        }
        let popup = GetLastActivePopup(parent);
        let Some(error) = Dialog::identify(popup) else {
            return false;
        };
        if error.owner != dialog.hwnd
            || error.process != dialog.process
            || !IsWindowVisible(popup).as_bool()
            || GetDlgItem(Some(popup), IDCANCEL.0).is_ok()
        {
            return false;
        }
        let Ok(ok) = GetDlgItem(Some(popup), IDOK.0) else {
            return false;
        };
        if !has_class(ok, "Button")
            || !text(ok, 24).is_some_and(|text| {
                matches!(
                    text.trim().replace('&', "").to_lowercase().as_str(),
                    "ok" | "ок"
                )
            })
            || [
                IDYES, IDNO, IDABORT, IDRETRY, IDIGNORE, IDTRYAGAIN, IDCONTINUE,
            ]
            .iter()
            .any(|id| GetDlgItem(Some(popup), id.0).is_ok())
        {
            return false;
        }
        let Some(_hidden) = Occluded::new(error) else {
            return false;
        };
        if PostMessageW(
            Some(popup),
            WM_COMMAND,
            WPARAM(IDOK.0 as usize),
            LPARAM(ok.0 as isize),
        )
        .is_err()
        {
            return false;
        }
        let start = Instant::now();
        while error.alive() && start.elapsed() < Duration::from_millis(250) {
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

fn has_class(hwnd: HWND, expected: &str) -> bool {
    let mut buffer = [0; 48];
    // SAFETY: a failed query returns 0. The output buffer is live and correctly sized.
    let size = unsafe { GetClassNameW(hwnd, &mut buffer) };
    size > 0
        && buffer[..size as usize]
            .iter()
            .copied()
            .eq(expected.encode_utf16())
}

#[derive(Default)]
struct Controls {
    button: HWND,
    edit: HWND,
    name: HWND,
    types: HWND,
    address: HWND,
}

impl Controls {
    fn read(hwnd: HWND) -> Self {
        unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> windows_core::BOOL {
            // SAFETY: EnumChildWindows is synchronous and this is its stack-owned accumulator.
            let controls = unsafe { &mut *(data.0 as *mut Controls) };
            let id = unsafe { GetDlgCtrlID(hwnd) };
            if id == OPEN_ID && has_class(hwnd, "Button") {
                controls.button = hwnd;
            } else if id == FILE_TYPE_ID && has_class(hwnd, "ComboBox") {
                controls.types = hwnd;
            } else if id == 1001 && has_class(hwnd, "ToolbarWindow32") {
                controls.address = hwnd;
            } else if id == FILE_NAME_ID || id == LEGACY_NAME_ID {
                if has_class(hwnd, "Edit") {
                    controls.edit = hwnd;
                } else if id == FILE_NAME_ID
                    && (has_class(hwnd, "ComboBox") || has_class(hwnd, "ComboBoxEx32"))
                {
                    controls.name = hwnd;
                }
            }
            true.into()
        }
        unsafe extern "system" fn find_edit(hwnd: HWND, data: LPARAM) -> windows_core::BOOL {
            if has_class(hwnd, "Edit") {
                // SAFETY: this is the synchronous callback's output slot.
                unsafe { *(data.0 as *mut HWND) = hwnd };
                return false.into();
            }
            true.into()
        }
        let mut controls = Self::default();
        // SAFETY: callbacks run synchronously, with correct stack pointers.
        unsafe {
            let _ = EnumChildWindows(Some(hwnd), Some(visit), LPARAM(&raw mut controls as isize));
            if controls.edit.is_invalid() && !controls.name.is_invalid() {
                let _ = EnumChildWindows(
                    Some(controls.name),
                    Some(find_edit),
                    LPARAM(&raw mut controls.edit as isize),
                );
            }
        }
        controls
    }

    fn mode(&self, hwnd: HWND, automation: Option<&IUIAutomation>) -> Option<Mode> {
        if let Some(caption) = text(self.button, 48) {
            return dialog_caption(&caption)
                .filter(|_| !self.edit.is_invalid() || uia_input(hwnd, automation).is_some());
        }
        let (automation, root) = uia_root(hwnd, automation)?;
        let button = uia_control(automation, &root, "1", false)?;
        // SAFETY: this is the accessibility control rooted at the verified modal.
        let caption = unsafe { button.CurrentName() }.ok()?.to_string();
        dialog_caption(&caption).filter(|_| uia_value(automation, &root).is_some())
    }

    fn types(&self) -> (Vec<FileType>, usize) {
        let Some(count) = send(self.types, CB_GETCOUNT, 0, 0) else {
            return (Vec::new(), 0);
        };
        let count = count.min(70);
        if count == 0 || count == 70 {
            return (Vec::new(), 0);
        }
        let selected = send(self.types, CB_GETCURSEL, 0, 0).unwrap_or(0);
        let types: Vec<_> = (0..count)
            .filter_map(|index| {
                let len = send(self.types, CB_GETLBTEXTLEN, index, 0)?;
                if len > 1024 {
                    return None;
                }
                let mut buffer = vec![0_u16; len + 1];
                // CB_GETLBTEXT is a system message. Windows marshals the UTF-16 output buffer.
                let size = send(
                    self.types,
                    CB_GETLBTEXT,
                    index,
                    buffer.as_mut_ptr() as isize,
                )?;
                let title = String::from_utf16_lossy(buffer.get(..size)?);
                Some(FileType::native(title, index))
            })
            .collect();
        let index = types
            .iter()
            .position(|kind| kind.native == Some(selected))
            .unwrap_or(0);
        (types, index)
    }
}

fn dialog_caption(text: &str) -> Option<Mode> {
    let text = text.trim().trim_end_matches(['.', '…']).replace('&', "");
    match text.to_lowercase().as_str() {
        "open" | "открыть" => Some(Mode::File),
        "select folder" | "choose folder" | "pick folder" | "выбор папки" | "выбрать папку" => {
            Some(Mode::Folder)
        }
        _ => None,
    }
}

fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<usize> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut value = 0;
    // SAFETY: callers supply valid arguments for the documented synchronous system messages.
    let reply = unsafe {
        SendMessageTimeoutW(
            hwnd,
            message,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            75,
            Some(&raw mut value),
        )
    };
    (reply.0 != 0).then_some(value)
}

fn text(hwnd: HWND, capacity: usize) -> Option<String> {
    let wide = text_wide(hwnd, capacity)?;
    Some(String::from_utf16_lossy(&wide))
}

fn text_wide(hwnd: HWND, capacity: usize) -> Option<Vec<u16>> {
    let mut buffer = vec![0_u16; capacity];
    let size = send(hwnd, WM_GETTEXT, capacity, buffer.as_mut_ptr() as isize)?;
    (size < capacity).then(|| {
        buffer.truncate(size);
        buffer
    })
}

fn uia_root(
    hwnd: HWND,
    automation: Option<&IUIAutomation>,
) -> Option<(&IUIAutomation, IUIAutomationElement)> {
    let automation = automation?;
    // SAFETY: the COM objects live on the worker apartment and the HWND is checked.
    Some((
        automation,
        unsafe { automation.ElementFromHandle(hwnd) }.ok()?,
    ))
}

fn uia_control(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    id: &str,
    edit: bool,
) -> Option<IUIAutomationElement> {
    // SAFETY: the conditions and elements belong to the initialized worker apartment.
    unsafe {
        let mut condition = automation
            .CreatePropertyCondition(UIA_AutomationIdPropertyId, &id.into())
            .ok()?;
        if edit {
            let kind = automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_EditControlTypeId.0.into())
                .ok()?;
            condition = automation
                .CreateAndCondition(&condition, &kind)
                .ok()?
                .into();
        }
        root.FindFirst(TreeScope_Descendants, &condition).ok()
    }
}

fn uia_value(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
) -> Option<IUIAutomationValuePattern> {
    let edit = uia_control(automation, root, "1148", true)?;
    // SAFETY: this is the verified edit rooted at the modal.
    unsafe { edit.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()
}

fn uia_input(hwnd: HWND, automation: Option<&IUIAutomation>) -> Option<IUIAutomationValuePattern> {
    let (automation, root) = uia_root(hwnd, automation)?;
    uia_value(automation, &root)
}

fn start_folder(
    hwnd: HWND,
    controls: &Controls,
    automation: Option<&IUIAutomation>,
) -> Option<PathBuf> {
    use windows::Win32::UI::Accessibility::UIA_ToolBarControlTypeId;
    if let Some(path) = text(controls.address, 4096)
        .as_deref()
        .and_then(address_path)
    {
        return Some(path);
    }
    let (automation, root) = uia_root(hwnd, automation)?;
    // SAFETY: the search is limited to the modal's descendants on the worker's COM apartment.
    unsafe {
        let toolbar = automation
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &UIA_ToolBarControlTypeId.0.into(),
            )
            .ok()?;
        let elements = root.FindAll(TreeScope_Descendants, &toolbar).ok()?;
        (0..elements.Length().ok()?.min(32)).find_map(|index| {
            let name = elements
                .GetElement(index)
                .ok()?
                .CurrentName()
                .ok()?
                .to_string();
            address_path(&name)
        })
    }
}

fn address_path(text: &str) -> Option<PathBuf> {
    let address = text
        .trim()
        .strip_prefix("Address:")
        .or_else(|| text.trim().strip_prefix("Адрес:"))
        .unwrap_or(text)
        .trim();
    let direct = PathBuf::from(address);
    if direct.is_absolute() {
        return Some(direct);
    }
    let parts: Vec<_> = address
        .split(['>', '›'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let drive_root = parts.iter().enumerate().find_map(|(index, part)| {
        let part = part
            .rsplit_once('(')
            .and_then(|(_, drive)| drive.strip_suffix(')'))
            .unwrap_or(part);
        matches!(part.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic())
            .then(|| (index, PathBuf::from(format!("{part}\\"))))
    });
    let (index, root) = drive_root.or_else(|| {
        parts
            .iter()
            .enumerate()
            .find_map(|(index, part)| Some((index, known_address(part)?)))
    })?;
    // Breadcrumbs after the identified root are names, not relative navigation.
    parts[index + 1..].iter().try_fold(root, |path, &part| {
        (!matches!(part, "." | "..") && !part.contains(['\\', '/', ':'])).then(|| path.join(part))
    })
}

fn known_address(name: &str) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
        FOLDERID_Pictures, FOLDERID_Videos,
    };
    let folder = match name.to_lowercase().as_str() {
        "desktop" | "рабочий стол" => &FOLDERID_Desktop,
        "documents" | "документы" => &FOLDERID_Documents,
        "downloads" | "загрузки" => &FOLDERID_Downloads,
        "pictures" | "изображения" => &FOLDERID_Pictures,
        "music" | "музыка" => &FOLDERID_Music,
        "videos" | "видео" => &FOLDERID_Videos,
        _ => return None,
    };
    crate::platform::windows::known_folder(folder)
}

fn submit(
    dialog: Dialog,
    mode: Mode,
    path: &Path,
    filter: Option<usize>,
    automation: Option<&IUIAutomation>,
) -> Result<(), &'static str> {
    match mode {
        Mode::File if !path.is_file() => {
            return Err("file_dialog.file_unavailable");
        }
        Mode::Folder if !path.is_dir() => {
            return Err("file_dialog.folder_unavailable");
        }
        _ => {}
    }
    let error = match mode {
        Mode::File => "file_dialog.file_return_failed",
        Mode::Folder => "file_dialog.folder_return_failed",
    };
    if !dialog.alive() {
        return Err(error);
    }
    let hwnd = dialog.hwnd();
    let controls = Controls::read(hwnd);
    if let Some(index) =
        filter.filter(|&index| send(controls.types, CB_GETCURSEL, 0, 0) != Some(index))
        && send(controls.types, CB_SETCURSEL, index, 0) == Some(index)
    {
        // SAFETY: only notifies the verified combo box's parent of the user-selected type.
        if let Ok(parent) = unsafe { GetParent(controls.types) } {
            let code = usize::try_from(CBN_SELCHANGE).unwrap_or_default() << 16;
            send(
                parent,
                WM_COMMAND,
                code | FILE_TYPE_ID as usize,
                controls.types.0 as isize,
            );
        }
    }
    let already_in_folder = mode == Mode::Folder
        && start_folder(hwnd, &controls, automation)
            .is_some_and(|current| arke_core::path::same(&current, path));
    let value = if already_in_folder {
        OsStr::new("")
    } else {
        path.as_os_str()
    };
    confirm_value(dialog, &controls, value, automation).ok_or(error)?;
    if mode == Mode::File || already_in_folder {
        return Ok(());
    }

    // The folder picker can treat a full path as navigation. Only confirm the current folder
    // after Windows reports that it reached the exact directory the user selected in Arke.
    let start = Instant::now();
    while dialog.alive() && start.elapsed() < Duration::from_millis(1200) {
        if dismiss_file_error(dialog) {
            return Err(selection_rejected(mode));
        }
        let controls = Controls::read(hwnd);
        if start_folder(hwnd, &controls, automation)
            .is_some_and(|current| arke_core::path::same(&current, path))
        {
            return confirm_value(dialog, &controls, OsStr::new(""), automation).ok_or(error);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if dialog.alive() {
        Err(selection_rejected(mode))
    } else {
        Ok(())
    }
}

fn selection_rejected(mode: Mode) -> &'static str {
    match mode {
        Mode::File => "file_dialog.file_rejected",
        Mode::Folder => "file_dialog.folder_rejected",
    }
}

fn confirm_value(
    dialog: Dialog,
    controls: &Controls,
    value: &OsStr,
    automation: Option<&IUIAutomation>,
) -> Option<()> {
    let hwnd = dialog.hwnd();
    let utf16 = arke_core::wide(value);
    let expected = &utf16[..utf16.len() - 1];
    let native_value = send(controls.edit, WM_SETTEXT, 0, utf16.as_ptr() as isize) == Some(1)
        && text_wide(controls.edit, utf16.len() + 1).as_deref() == Some(expected);
    if !native_value {
        let edit = uia_input(hwnd, automation)?;
        let value = BSTR::from_wide(expected);
        // SAFETY: the string lives through the call, and the edit is scoped to the modal.
        unsafe {
            edit.SetValue(&value).ok()?;
            if edit.CurrentValue().ok()? != value {
                return None;
            }
        }
    }
    if !dialog.alive() {
        return None;
    }
    if !controls.button.is_invalid() {
        // SAFETY: the command is the Open button's notification to its verified modal.
        return unsafe {
            PostMessageW(
                Some(hwnd),
                WM_COMMAND,
                WPARAM(OPEN_ID as usize),
                LPARAM(controls.button.0 as isize),
            )
        }
        .ok();
    }
    let (automation, root) = uia_root(hwnd, automation)?;
    let button = uia_control(automation, &root, "1", false)?;
    // SAFETY: the dialog and its Open button were verified before it was presented to the user.
    unsafe {
        button
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .and_then(|invoke| invoke.Invoke())
    }
    .ok()
}

#[cfg(test)]
#[test]
fn picker_buttons_distinguish_files_and_folders_from_save() {
    for text in ["&Open", "О&ткрыть", "Open…"] {
        assert_eq!(dialog_caption(text), Some(Mode::File));
    }
    for text in ["Select &Folder", "Выбор папки", "Выбрать папку"] {
        assert_eq!(dialog_caption(text), Some(Mode::Folder));
    }
    for text in ["Save", "Сохранить", "OK"] {
        assert_eq!(dialog_caption(text), None);
    }
}

#[cfg(test)]
#[test]
fn address_recovers_the_selected_folder_from_a_path_or_breadcrumb() {
    assert_eq!(
        address_path(r"Адрес: D:\Проекты\Архив"),
        Some(PathBuf::from(r"D:\Проекты\Архив")),
    );
    assert_eq!(
        address_path("Address: Desktop › This PC › Work (D:) › Pictures › 2026"),
        Some(PathBuf::from(r"D:\Pictures\2026")),
    );
    assert_eq!(address_path("Up"), None);
    assert_eq!(address_path("Address: This PC > Work (D:) > .."), None);
}

#[cfg(test)]
#[test]
fn clipping_keeps_a_native_window_recoverable() {
    // SAFETY: this test-owned Win32 window is never shown or activated.
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Arke test"),
            WS_POPUP,
            0,
            0,
            64,
            64,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let mut rect = RECT::default();
        assert_eq!(GetWindowRgnBox(hwnd, &raw mut rect), RGN_ERROR);
        SetPropW(hwnd, MARKER, Some(HANDLE(CLIPPED as *mut _))).unwrap();
        let clipped = clip(hwnd);
        let empty_region = GetWindowRgnBox(hwnd, &raw mut rect) == NULLREGION;
        restore(hwnd);
        let restored = GetWindowRgnBox(hwnd, &raw mut rect) == RGN_ERROR;
        let marker_removed = GetPropW(hwnd, MARKER).is_invalid();
        DestroyWindow(hwnd).unwrap();
        assert!(clipped && empty_region && restored && marker_removed);
    }
}

#[cfg(test)]
#[test]
fn file_dialog_waits_for_the_native_show_and_activates_once_per_return_to_its_caller() {
    let make_window = |owner| {
        // SAFETY: these test-owned Win32 windows are never shown or activated.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Arke focus test"),
                WS_POPUP,
                0,
                0,
                64,
                64,
                owner,
                None,
                None,
                None,
            )
            .unwrap()
        }
    };
    let caller = make_window(None);
    let owner = make_window(Some(caller));
    let dialog_window = make_window(Some(owner));
    let unrelated = make_window(None);
    let dialog = Dialog {
        hwnd: dialog_window.0 as isize,
        owner: owner.0 as isize,
        ..Dialog::test_dialog()
    };
    let matches = [caller, owner, dialog_window, unrelated, HWND::default()]
        .map(|window| dialog.matches_foreground(window));
    let mut takeover = Takeover::new(Occluded(dialog), Mode::File);
    let before_ready = takeover.request_activation(caller, unrelated);
    takeover.ready = true;
    let before_native_show = takeover.request_activation(caller, unrelated);
    takeover.was_visible = true;
    let first_show = takeover.request_activation(caller, caller);
    let same_caller = takeover.request_activation(dialog_window, caller);
    let leaving = takeover.request_activation(unrelated, dialog_window);
    let returning = takeover.request_activation(owner, unrelated);
    let repeat = takeover.request_activation(caller, owner);
    for window in [unrelated, dialog_window, owner, caller] {
        // SAFETY: windows are destroyed on their creating thread, in reverse order.
        unsafe { DestroyWindow(window) }.unwrap();
    }
    assert_eq!(matches, [true, true, true, false, false]);
    assert_eq!(
        [
            before_ready,
            before_native_show,
            first_show,
            same_caller,
            leaving,
            returning,
            repeat,
        ],
        [false, false, true, false, false, true, false],
    );
}
