//! A background Arke process for the experimental system dialog takeover.

use std::process::ExitCode;
use std::sync::Arc;

use gpui::{App, BorrowAppContext as _, QuitMode};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent};
use windows::core::{PCWSTR, w};

use super::{OpenDialog, Picker, Request, bind_name, native};
use crate::explorer::Services;
use crate::global_search::GlobalSearch;
use crate::platform::{SystemShell, sys};

const STOP: PCWSTR = w!("Local\\Arke.FileDialogs.Stop.1");

struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn run_cli(arg: Option<&str>) -> Option<ExitCode> {
    match arg {
        Some("--file-dialogs") => Some(run()),
        Some("--stop-file-dialogs") => {
            // SAFETY: accesses only this feature's per-session kernel event.
            if let Ok(handle) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, STOP) } {
                let event = EventHandle(handle);
                let result = unsafe { SetEvent(event.0) };
                return Some(if result.is_ok() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            native::restore_leftovers();
            Some(ExitCode::SUCCESS)
        }
        _ => None,
    }
}

fn run() -> ExitCode {
    // SAFETY: a named event with no inherited handles or custom security attributes.
    let Ok(handle) = (unsafe { CreateEventW(None, true, false, STOP) }) else {
        return ExitCode::FAILURE;
    };
    let stop = EventHandle(handle);
    // SAFETY: reads CreateEventW's documented thread-local last-error value.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return ExitCode::SUCCESS;
    }
    init_log("file-dialogs.log");
    native::restore_leftovers();
    let (events_tx, events_rx) = flume::unbounded();
    let (commands_tx, commands_rx) = flume::unbounded();
    let handle = stop.0.0 as isize;
    let Ok(watcher) = std::thread::Builder::new()
        .name("file-dialogs".into())
        .spawn(move || {
            native::watch(handle, events_tx, commands_rx);
        })
    else {
        return ExitCode::FAILURE;
    };

    run_workspace(move |cx, services, start| {
        cx.spawn(async move |cx| {
            while let Ok(event) = events_rx.recv_async().await {
                cx.update(|cx| match event {
                    native::Event::Open(dialog, caller, open) => {
                        let request = Request {
                            dialog,
                            caller,
                            commands: commands_tx.clone(),
                        };
                        open_native(open, request, &start, &services, cx);
                    }
                    native::Event::Activate(dialog) => activate_picker(dialog, cx),
                    native::Event::Gone(dialog, return_focus) => close_if(dialog, return_focus, cx),
                    native::Event::Stop => cx.quit(),
                });
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });

    // SAFETY: the worker is joined before the stop handle is closed. It restores any pending modal.
    let _ = unsafe { SetEvent(stop.0) };
    crate::crashlog::flush(std::time::Duration::from_millis(150));
    if watcher.join().is_err() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn init_log(name: &str) {
    crate::crashlog::init_at(
        std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name(name)),
    );
}

fn run_workspace(setup: impl FnOnce(&mut App, Services, std::path::PathBuf) + 'static) {
    sys::refresh_ui_settings();
    rust_i18n::set_locale(&sys::ui_locale());
    // Keep this helper's first frame opaque, including during cold initialization.
    crate::theme::set_mica_available(false);
    let settings = crate::settings::file_dialog_settings();
    let start = settings
        .recent
        .first()
        .filter(|path| super::local_path(path))
        .cloned()
        .unwrap_or_else(crate::app_windows::home_folder);
    arke_core::fs::mark_ui_thread();
    arke_core::archive::set_free_space(sys::free_space);
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            let store = crate::settings::SettingsStore::init(None, cx);
            store.update(cx, |store, cx| {
                store.update(|current| *current = settings, cx)
            });
            crate::commands::init(&store, cx);
            sys::sync_ui_settings(cx);
            crate::follow_settings::follow_language_setting(&store, cx);
            crate::follow_settings::follow_native_caption(&store, cx);
            crate::follow_settings::start_type_names(cx);
            crate::folder_views::FolderViewStore::init(None, cx);
            crate::search_history::SearchHistory::init(None, cx);
            crate::saved_workspaces::WorkspaceStore::init(None, cx);
            crate::shelf::ShelfStore::init(None, cx);
            let remotes = crate::remote_shell::start(&store, cx);
            let services = Services {
                fs: Arc::new(arke_remote::RoutingFs::new(
                    Arc::new(arke_core::RealFs),
                    Arc::clone(&remotes),
                )),
                shell: Arc::new(crate::remote_shell::RemoteShell::new(
                    Arc::new(SystemShell),
                    Arc::clone(&remotes),
                )),
                remotes,
            };
            GlobalSearch::init_for_picker(
                Arc::clone(&services.fs),
                Arc::clone(&services.shell),
                cx,
            );
            crate::finish_first::init(services.clone(), cx);
            observe_picker_close(cx);
            setup(cx, services, start);
        });
}

pub(super) fn observe_picker_close(cx: &App) {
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
    .detach();
}

fn open_picker(
    open: OpenDialog,
    request: Request,
    fallback: &std::path::Path,
    services: &Services,
    cx: &mut App,
) -> Option<gpui::WindowHandle<crate::workspace::Workspace>> {
    if cx.has_global::<Picker>() {
        request.give_back();
        return None;
    }
    let start = open
        .initial_folder
        .clone()
        .unwrap_or_else(|| fallback.to_path_buf());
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
    cx.update_global::<Picker, _>(|picker, _| picker.window = Some(window.window_id()));
    Some(window)
}

fn open_native(
    open: OpenDialog,
    request: Request,
    fallback: &std::path::Path,
    services: &Services,
    cx: &mut App,
) {
    let dialog = request.dialog;
    let commands = request.commands.clone();
    let Some(window) = open_picker(open, request, fallback, services, cx) else {
        return;
    };
    let id = window.window_id();
    cx.spawn(async move |cx| {
        let settings = cx
            .background_executor()
            .spawn(async { crate::settings::file_dialog_settings() })
            .await;
        cx.update(|cx| {
            if cx
                .try_global::<Picker>()
                .is_some_and(|picker| picker.window == Some(id))
            {
                let store = crate::settings::SettingsStore::global(cx);
                store.update(cx, |store, cx| {
                    store.update(|current| *current = settings, cx)
                });
            }
        });
    })
    .detach();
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

fn remove_picker_window(id: Option<gpui::WindowId>, cx: &mut App) {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find(|window| Some(window.window_id()) == id)
    {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}
