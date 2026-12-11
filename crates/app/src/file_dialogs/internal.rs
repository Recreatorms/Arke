//! File requests originating in Arke have no native dialog to intercept or dismiss.
use super::*;
use gpui::WindowId;
use std::collections::HashMap;
use windows::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

struct Session {
    form: Form,
    parent: WindowId,
    owner: isize,
    result: flume::Sender<PathBuf>,
}

#[derive(Default)]
struct Sessions {
    pending: Option<Session>,
    windows: HashMap<WindowId, Session>,
    closed: Option<Subscription>,
}
impl Global for Sessions {}

pub(super) fn form(id: WindowId, cx: &App) -> Option<&Form> {
    cx.try_global::<Sessions>()
        .and_then(|s| s.windows.get(&id))
        .map(|s| &s.form)
        .or_else(|| {
            cx.try_global::<Picker>()
                .filter(|p| p.window == Some(id))
                .map(|p| &p.form)
        })
}

pub(super) fn form_mut(id: WindowId, cx: &mut App) -> Option<&mut Form> {
    if cx
        .try_global::<Sessions>()
        .is_some_and(|s| s.windows.contains_key(&id))
    {
        return cx
            .global_mut::<Sessions>()
            .windows
            .get_mut(&id)
            .map(|s| &mut s.form);
    }
    cx.has_global::<Picker>()
        .then(|| cx.global_mut::<Picker>())
        .filter(|p| p.window == Some(id))
        .map(|p| &mut p.form)
}

pub(super) fn register(id: WindowId, cx: &mut App) -> bool {
    if let Some(mut pending) = cx.default_global::<Sessions>().pending.take() {
        pending.form.window = Some(id);
        cx.global_mut::<Sessions>().windows.insert(id, pending);
        return true;
    }
    false
}

pub(super) fn submit(id: WindowId, cx: &mut App, paths: &[PathBuf]) -> bool {
    let Some(session) = cx.try_global::<Sessions>().and_then(|s| s.windows.get(&id)) else {
        return false;
    };
    if session.form.sending {
        return true;
    }
    let path = match paths {
        [path] if local_path(path) => path.clone(),
        _ => {
            let form = form_mut(id, cx).unwrap();
            form.error = Some(if paths.len() == 1 {
                "file_dialog.local_file"
            } else {
                "file_dialog.one_file"
            });
            cx.refresh_windows();
            return true;
        }
    };
    form_mut(id, cx).unwrap().sending = true;
    cx.spawn(async move |cx| {
        let valid = cx
            .background_executor()
            .spawn({
                let path = path.clone();
                async move { path.is_file() }
            })
            .await;
        cx.update(|cx| {
            let Some(session) = cx.global_mut::<Sessions>().windows.get_mut(&id) else {
                return;
            };
            if valid {
                let _ = session.result.try_send(path);
                service::remove_picker_window(Some(id), cx);
            } else {
                session.form.sending = false;
                session.form.error = Some("file_dialog.local_file");
                cx.refresh_windows();
            }
        });
    })
    .detach();
    cx.refresh_windows();
    true
}

pub(crate) fn choose_file(
    services: &crate::explorer::Services,
    start: PathBuf,
    filter: String,
    parent: &Window,
    cx: &mut App,
) -> Option<flume::Receiver<PathBuf>> {
    let owner = crate::shell::window_ref(parent)?.raw();
    let parent = parent.window_handle().window_id();
    if cx.default_global::<Sessions>().closed.is_none() {
        let subscription = cx.on_window_closed(|cx, id| {
            let sessions = cx.global_mut::<Sessions>();
            if let Some(session) = sessions.windows.remove(&id) {
                let owner = HWND(session.owner as *mut _);
                // The callback precedes destruction of the owned HWND. Windows can now
                // reactivate its enabled owner when the foreground picker closes.
                unsafe {
                    let _ = EnableWindow(owner, true);
                }
            }
            let child = sessions
                .windows
                .iter()
                .find(|(_, s)| s.parent == id)
                .map(|(id, _)| *id);
            if child.is_some() {
                cx.defer(move |cx| service::remove_picker_window(child, cx));
            }
        });
        cx.global_mut::<Sessions>().closed = Some(subscription);
    }
    if cx
        .global::<Sessions>()
        .windows
        .values()
        .any(|s| s.parent == parent)
    {
        return None;
    }
    let open = OpenDialog {
        mode: Mode::File,
        types: vec![FileType::new(filter, None)],
        selected: 0,
        initial_name: String::new(),
        initial_folder: None,
        placement: None,
    };
    let mut form = Form::new(&open, cx);
    form.ready = true;
    let (result, rx) = flume::bounded(1);
    cx.global_mut::<Sessions>().pending = Some(Session {
        form,
        parent,
        owner,
        result,
    });
    let placement =
        native::Placement::read(HWND(owner as *mut _)).and_then(|p| p.window_bounds(cx));
    let window = crate::app_windows::open_file_dialog_window(cx, services, start, placement);
    cx.global_mut::<Sessions>().pending.take();
    let window = window?;
    let bound = window.update(cx, bind_name).is_ok();
    let shown = gpui::AnyWindowHandle::from(window).update(cx, |_, window, cx| {
        let hwnd = HWND(crate::shell::window_ref(window)?.raw() as *mut _);
        let owner = HWND(owner as *mut _);
        if !bound {
            return None;
        }
        window.draw(cx).clear(cx);
        window.present();
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            let _ = EnableWindow(owner, false);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Some(())
    });
    if !matches!(shown, Ok(Some(()))) {
        service::remove_picker_window(Some(window.window_id()), cx);
        return None;
    }
    Some(rx)
}
