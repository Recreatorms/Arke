//! The resident Arke's worker for standard Windows selection dialogs.

use std::process::ExitCode;
use std::sync::Arc;

use gpui::{App, BorrowAppContext as _, Global, Subscription};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent};
use windows::core::{PCWSTR, w};

use super::{OpenDialog, Picker, Request, bind_name, native};
use crate::explorer::Services;

const STOP: PCWSTR = w!("Local\\Arke.FileDialogs.Stop.1");

struct EventHandle(isize);

impl EventHandle {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }

    fn signal(&self) -> bool {
        // SAFETY: the owner keeps the event handle alive.
        unsafe { SetEvent(self.handle()) }.is_ok()
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the handle.
        let _ = unsafe { CloseHandle(self.handle()) };
    }
}

pub(crate) fn stop() -> ExitCode {
    // SAFETY: accesses only this feature's per-session kernel event.
    if let Ok(handle) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, STOP) } {
        return if EventHandle(handle.0 as isize).signal() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    native::restore_leftovers();
    ExitCode::SUCCESS
}

struct Watcher {
    stop: Arc<EventHandle>,
    _quit: Subscription,
    _closed: Subscription,
}

impl Global for Watcher {}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.signal();
    }
}

pub(crate) fn watching(cx: &App) -> bool {
    cx.has_global::<Watcher>()
}

pub(crate) fn start(services: &Services, cx: &mut App) -> bool {
    if watching(cx) {
        return true;
    }
    // SAFETY: a named event with no inherited handles or custom security attributes.
    let Ok(handle) = (unsafe { CreateEventW(None, true, false, STOP) }) else {
        return false;
    };
    // SAFETY: reads CreateEventW's documented thread-local last-error value.
    let running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let stop = Arc::new(EventHandle(handle.0 as isize));
    if running {
        return false;
    }
    let (events_tx, events_rx) = flume::unbounded();
    let (commands_tx, commands_rx) = flume::unbounded();
    let worker_stop = Arc::clone(&stop);
    let (done_tx, done_rx) = flume::bounded(1);
    if std::thread::Builder::new()
        .name("file-dialogs".into())
        .spawn(move || {
            native::restore_leftovers();
            native::watch(worker_stop.0, events_tx, commands_rx);
            let _ = done_tx.send(());
        })
        .is_err()
    {
        return false;
    };
    let quit_stop = Arc::clone(&stop);
    let quit = cx.on_app_quit(move |_| {
        quit_stop.signal();
        let done = done_rx.clone();
        async move {
            let _ = done.recv_async().await;
        }
    });
    cx.set_global(Watcher {
        stop,
        _quit: quit,
        _closed: observe_picker_close(cx),
    });
    log::info!("file dialogs: watcher started in the resident Arke");
    let services = services.clone();
    cx.spawn(async move |cx| {
        while let Ok(event) = events_rx.recv_async().await {
            cx.update(|cx| match event {
                native::Event::Open(dialog, caller, open) => {
                    let request = Request {
                        dialog,
                        caller,
                        commands: commands_tx.clone(),
                    };
                    open_native(open, request, &services, cx);
                }
                native::Event::Activate(dialog) => activate_picker(dialog, cx),
                native::Event::Gone(dialog, return_focus) => close_if(dialog, return_focus, cx),
            });
        }
        cx.update(|cx| {
            cx.remove_global::<Watcher>();
            if cx.has_global::<Picker>() {
                let picker = cx.remove_global::<Picker>();
                remove_picker_window(picker.window, cx);
            }
            log::info!("file dialogs: watcher stopped");
        });
    })
    .detach();
    true
}

pub(super) fn observe_picker_close(cx: &App) -> Subscription {
    cx.on_window_closed(|cx, window| {
        if cx
            .try_global::<Picker>()
            .is_some_and(|picker| picker.window == Some(window))
        {
            let request = cx.remove_global::<Picker>().request;
            // The close callback runs before GPUI releases the native picker window.
            cx.defer(move |_| request.picker_closed());
        }
    })
}

fn open_picker(
    open: OpenDialog,
    request: Request,
    services: &Services,
    cx: &mut App,
) -> Option<gpui::WindowHandle<crate::workspace::Workspace>> {
    if cx.has_global::<Picker>() {
        request.give_back();
        return None;
    }
    let start = open.initial_folder.clone().unwrap_or_else(|| {
        crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .recent
            .first()
            .filter(|path| super::local_path(path))
            .cloned()
            .unwrap_or_else(crate::app_windows::home_folder)
    });
    let picker = Picker::new(&open, request, cx);
    cx.set_global(picker);
    let placement = open
        .placement
        .and_then(|placement| placement.window_bounds(cx));
    let Some(window) = crate::app_windows::open_file_dialog_window(cx, services, start, placement)
    else {
        cx.remove_global::<Picker>().request.give_back();
        return None;
    };
    Some(window)
}

fn open_native(open: OpenDialog, request: Request, services: &Services, cx: &mut App) {
    let dialog = request.dialog;
    let commands = request.commands.clone();
    let Some(window) = open_picker(open, request, services, cx) else {
        return;
    };
    if window.update(cx, bind_name).is_err() {
        return;
    }
    let _ = gpui::AnyWindowHandle::from(window).update(cx, |_, window, cx| {
        window.refresh();
        // The Windows frame loop skips hidden windows. Submit the first frame here,
        // while the window is still hidden and has its final size and content.
        window.draw(cx).clear(cx);
        window.present();
        log::info!("file dialog: first frame ready");
        let _ = commands.send(native::Command::Ready(dialog));
    });
}

fn close_if(target: native::Dialog, return_focus: bool, cx: &mut App) {
    if cx
        .try_global::<Picker>()
        .is_some_and(|picker| picker.request.dialog == target)
    {
        if return_focus {
            close_picker(cx);
        } else {
            let picker = cx.remove_global::<Picker>();
            remove_picker_window(picker.window, cx);
        }
    }
}

fn activate_picker(target: native::Dialog, cx: &mut App) {
    let Some(picker) = cx
        .try_global::<Picker>()
        .filter(|picker| picker.request.dialog == target)
    else {
        return;
    };
    if !target.alive() || !target.foreground() {
        return;
    }
    let id = picker.window;
    let first_activation = !picker.ready;
    let window = cx
        .windows()
        .into_iter()
        .find(|window| Some(window.window_id()) == id)
        .and_then(|window| window.downcast::<crate::workspace::Workspace>());
    if let Some(window) = window {
        if first_activation {
            cx.update_global::<Picker, _>(|picker, _| picker.ready = true);
        }
        let _ = window.update(cx, |_, window, _| {
            if let Some(hwnd) = crate::shell::window_ref(window) {
                crate::platform::windows::bring_to_front_when(
                    hwnd,
                    Some(target.thread()),
                    true,
                    move || target.alive() && target.foreground(),
                );
            }
        });
    }
}

pub(super) fn close_picker(cx: &mut App) {
    let id = cx.try_global::<Picker>().and_then(|picker| picker.window);
    remove_picker_window(id, cx);
}

pub(super) fn remove_picker_window(id: Option<gpui::WindowId>, cx: &mut App) {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find(|window| Some(window.window_id()) == id)
    {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}
