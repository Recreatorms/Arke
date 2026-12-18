//! GPUI tests for windows and sessions: single window mode routing what other programs and a
//! second `arke.exe` ask for (`open_request.rs`), and the last session saving and restoring
//! every window (`session.rs`).

use super::*;
use crate::instance::OpenRequest;
use crate::settings::{
    Session, SessionTab, SessionWindow, SettingsStore, StartLocation, WindowPlace,
};

fn p(path: &str) -> PathBuf {
    PathBuf::from(path)
}

fn services(fs: &Arc<FakeFs>) -> Services {
    Services {
        fs: Arc::clone(fs) as Arc<dyn arke_core::fs::Fs>,
        shell: Arc::new(FakeShell::default()),
        remotes: crate::remote_shell::test_remotes(),
    }
}

/// A window whose size changes as it is shown is laid out for the size it has then (#1756): one
/// that came back behind another had its contents too small until it was clicked.
#[gpui::test]
fn a_window_fills_the_size_it_is_shown_with(cx: &mut TestAppContext) {
    let shown = gpui::size(gpui::px(900.), gpui::px(700.));
    cx.resize_next_window_when_shown(shown);
    let (_ws, cx) = setup_workspace(cx, fake_fs(), r"C:\a");
    cx.run_until_parked();
    assert_eq!(cx.update(|window, _| window.viewport_size()), shown);
}

fn fake_fs() -> Arc<FakeFs> {
    let fs = FakeFs::new();
    for dir in [r"C:\a", r"C:\b", r"C:\c", r"C:\d"] {
        fs.insert_many(dir, 1);
    }
    fs
}

/// Settings read, with `f` applied.
fn settings(cx: &mut TestAppContext, f: impl FnOnce(&mut crate::settings::Settings)) {
    cx.update(|cx| {
        SettingsStore::global(cx).update(cx, |store, cx| {
            f(&mut store.settings);
            store.mark_loaded(cx);
        });
    });
}

fn saved_windows(cx: &mut TestAppContext) -> Vec<SessionWindow> {
    cx.update(|cx| {
        SettingsStore::global(cx)
            .read(cx)
            .settings
            .session_windows
            .clone()
    })
}

/// The first folder of each saved window.
fn saved_firsts(cx: &mut TestAppContext) -> Vec<PathBuf> {
    saved_windows(cx)
        .iter()
        .filter_map(|w| w.first_folder().cloned())
        .collect()
}

fn workspaces(cx: &TestAppContext) -> Vec<gpui::WindowHandle<Workspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Workspace>())
        .collect()
}

/// The folder of each tab of `window`.
fn tabs_of(window: gpui::WindowHandle<Workspace>, cx: &mut TestAppContext) -> Vec<Option<PathBuf>> {
    cx.update(|cx| {
        let ws = window.read(cx).unwrap();
        tab_paths(ws, cx)
    })
}

/// The page the shown tab of `window` shows, read from its tabs as a screen reader does.
fn page_of(window: gpui::WindowHandle<Workspace>, cx: &mut TestAppContext) -> Option<String> {
    let mut window = VisualTestContext::from_window(window.into(), cx);
    shown_page(&mut window)
}

fn request(path: Option<&str>, new_window: bool) -> OpenRequest {
    OpenRequest {
        path: path.map(p),
        bench: None,
        bench_out: None,
        launched_unix_ms: 0,
        page: None,
        new_window,
        from_handler: false,
    }
}

fn tab(path: &str) -> SessionTab {
    SessionTab {
        panes: vec![p(path)],
        active_pane: 0,
        ratio: 0.5,
        pinned: false,
        name: None,
        synced: false,
        home: false,
        page: None,
        expanded: Vec::new(),
        other: serde_json::Map::new(),
    }
}

/// The app with no window open yet.
fn no_window_yet(cx: &mut TestAppContext) {
    arke_core::fs::mark_ui_thread();
    rust_i18n::set_locale("en");
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::text_input::bind_keys(cx);
        crate::explorer::bind_keys(cx);
        crate::workspace::bind_keys(cx);
    });
}

#[cfg(windows)]
#[gpui::test]
fn file_dialog_footer_keeps_type_right_of_name_and_buttons_below(cx: &mut TestAppContext) {
    no_window_yet(cx);
    let services = services(&fake_fs());
    let window = cx.update(|cx| {
        let _ = crate::file_dialogs::set_test_picker(cx);
        crate::app_windows::open_file_dialog_window(cx, &services, p(r"C:\a"), None).unwrap()
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let name = visual.debug_bounds("file-dialog-name").unwrap();
    let kind = visual.debug_bounds("file-dialog-type").unwrap();
    let open = visual.debug_bounds("file-dialog-open").unwrap();
    let cancel = visual.debug_bounds("file-dialog-cancel").unwrap();
    assert!(kind.origin.x >= name.origin.x + name.size.width);
    assert!((kind.center().y - name.center().y).abs() <= gpui::px(1.));
    assert!(open.origin.y >= kind.origin.y + kind.size.height);
    assert!(cancel.origin.x > open.origin.x);
    assert!(visual.debug_bounds("file-dialog-restore").is_none());
    visual.simulate_click(kind.center(), gpui::Modifiers::none());
    let popup = visual.debug_bounds("file-dialog-types").unwrap();
    assert!((popup.bottom() - kind.top()).abs() <= gpui::px(1.));
    assert!((popup.right() - kind.right()).abs() <= gpui::px(1.));
    assert!(popup.size.width > kind.size.width);
    let filter = visual.debug_bounds("file-dialog-type-option-1").unwrap();
    let masks = visual.debug_bounds("file-dialog-type-masks-1").unwrap();
    assert!(masks.bottom() <= filter.bottom());
    visual.simulate_click(filter.center(), gpui::Modifiers::none());
    assert!(visual.debug_bounds("file-dialog-types").is_none());
}

#[cfg(windows)]
#[gpui::test]
fn file_dialog_folder_picker_filters_the_list_and_returns_the_selected_folder(
    cx: &mut TestAppContext,
) {
    no_window_yet(cx);
    let fs = fake_fs();
    fs.insert_dir(r"C:\a\Selected folder", Vec::new());
    let services = services(&fs);
    let (window, view, chosen) = cx.update(|cx| {
        let chosen = crate::file_dialogs::set_test_folder_picker(cx);
        let window =
            crate::app_windows::open_file_dialog_window(cx, &services, p(r"C:\a"), None).unwrap();
        let view = window.read(cx).unwrap().active_view().clone();
        (window, view, chosen)
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    wait_until(&mut visual, &view, "folder picker listing", |view| {
        view.view().is_some_and(|entries| !entries.is_empty())
    });
    view.update(&mut visual, |view, cx| {
        let entries = view.view().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, "Selected folder");
        view.select_index(0, cx);
    });
    assert!(visual.debug_bounds("file-dialog-type").is_none());
    let select = visual.debug_bounds("file-dialog-open").unwrap();
    visual.simulate_click(select.center(), gpui::Modifiers::none());
    assert_eq!(chosen(), Some(p(r"C:\a\Selected folder")));
}

#[cfg(windows)]
#[gpui::test]
fn file_dialog_windows_follow_live_settings_without_entering_the_explorer_session(
    cx: &mut TestAppContext,
) {
    use crate::explorer::ViewMode;

    no_window_yet(cx);
    let services = services(&fake_fs());
    settings(cx, |s| {
        s.default_view = ViewMode::Details;
        s.remember_folder_views = false;
    });
    let main = cx.update(|cx| {
        assert!(crate::app_windows::open_explorer(
            cx,
            &services,
            Some(p(r"C:\b")),
            None,
            Instant::now()
        ));
        crate::app_windows::last_window(cx).unwrap()
    });
    for folder in [false, true] {
        let picker = cx.update(|cx| {
            if folder {
                let _ = crate::file_dialogs::set_test_folder_picker(cx);
            } else {
                let _ = crate::file_dialogs::set_test_picker(cx);
            }
            let picker =
                crate::app_windows::open_file_dialog_window(cx, &services, p(r"C:\a"), None)
                    .unwrap();
            crate::file_dialogs::observe_test_picker_window(picker.window_id(), cx);
            assert_eq!(crate::app_windows::last_window(cx), Some(main));
            assert!(!crate::file_dialogs::submit(
                main.window_id(),
                cx,
                &[p(r"C:\b\example.txt")]
            ));
            picker
        });
        for mode in [ViewMode::List, ViewMode::Details] {
            settings(cx, |s| s.default_view = mode);
            cx.run_until_parked();
            cx.update(|cx| {
                for window in [main, picker] {
                    assert_eq!(
                        window.read(cx).unwrap().active_view().read(cx).view_mode,
                        mode
                    );
                }
            });
        }
        assert!(!saved_firsts(cx).contains(&p(r"C:\a")));
        cx.update(|cx| {
            let _ = picker.update(cx, |_, window, _| window.remove_window());
        });
        cx.run_until_parked();
    }
}

#[cfg(windows)]
#[gpui::test]
fn file_dialog_cancel_closes_only_the_arke_picker_and_cancels_the_native_request(
    cx: &mut TestAppContext,
) {
    no_window_yet(cx);
    let services = services(&fake_fs());
    let (other, picker, cancelled) = cx.update(|cx| {
        assert!(crate::app_windows::open_explorer(
            cx,
            &services,
            Some(p(r"C:\b")),
            None,
            Instant::now()
        ));
        let other = crate::app_windows::last_window(cx).unwrap();
        let cancelled = crate::file_dialogs::set_test_picker(cx);
        let picker =
            crate::app_windows::open_file_dialog_window(cx, &services, p(r"C:\a"), None).unwrap();
        crate::file_dialogs::observe_test_picker_window(picker.window_id(), cx);
        (other, picker, cancelled)
    });
    let mut visual = VisualTestContext::from_window(picker.into(), cx);
    let cancel = visual.debug_bounds("file-dialog-cancel").unwrap();
    visual.simulate_click(cancel.center(), gpui::Modifiers::none());
    visual.run_until_parked();

    cx.update(|cx| {
        assert!(picker.read(cx).is_err());
        assert!(other.read(cx).is_ok());
    });
    assert!(
        cancelled(),
        "closing Arke must cancel the original request without restoring it"
    );
}

/// A plain launch from the taskbar goes to the resident workspace in single-window
/// mode. Successful IPC alone does not mean that Windows made its HWND visible.
#[cfg(windows)]
#[test]
#[ignore = "requires a Windows desktop and the DirectX renderer"]
fn taskbar_launch_reveals_a_hidden_workspace() {
    use gpui::AppContext as _;
    use ::windows::Win32::Foundation::HWND;
    use ::windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    let (result, observed) = flume::bounded(1);
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            let services = services(&fake_fs());
            SettingsStore::global(cx).update(cx, |store, cx| {
                store.settings.single_window = true;
                store.settings.start_location = StartLocation::HomePage;
                store.mark_loaded(cx);
            });
            let first = services.clone();
            let window = cx
                .open_window(
                    gpui::WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |window, cx| {
                        cx.new(|cx| {
                            Workspace::new(
                                first, p(r"C:\a"), false, None, None, Instant::now(), window, cx,
                            )
                        })
                    },
                )
                .unwrap();
            let raw = window
                .update(cx, |_, window, _| {
                    crate::shell::window_ref(window).unwrap().raw()
                })
                .unwrap();
            // SAFETY: this test owns the workspace and holds it open until the check finishes.
            let visible = move || unsafe { IsWindowVisible(HWND(raw as *mut _)) }.as_bool();
            assert!(!visible());
            assert!(crate::open_request::handle_open(
                cx,
                &services,
                request(None, false),
                Instant::now(),
            ));
            cx.spawn(async move |cx| {
                for _ in 0..100 {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                    if visible() {
                        break;
                    }
                }
                cx.update(|cx| {
                    let _ = result.send((visible(), cx.windows().len()));
                    window.update(cx, |_, window, _| window.remove_window()).unwrap();
                });
                // Let the renderer destroy the HWND and detach accessibility before COM exits.
                cx.background_executor().timer(Duration::from_millis(150)).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(observed.try_recv().unwrap(), (true, 1));
}

#[cfg(windows)]
#[test]
#[ignore = "requires the actual Windows DirectX renderer"]
fn file_dialog_workspace_draws_into_a_hidden_native_window() {
    use ::windows::Win32::Foundation::HWND;
    use ::windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    let (result, rendered) = flume::bounded(1);
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            let _ = crate::file_dialogs::set_test_picker(cx);
            let services = services(&fake_fs());
            let picker =
                crate::app_windows::open_file_dialog_window(cx, &services, p(r"C:\a"), None)
                    .expect("creating the file picker");
            let frame = gpui::AnyWindowHandle::from(picker)
                .update(cx, |_, window, cx| {
                    let hwnd = HWND(crate::shell::window_ref(window).unwrap().raw() as *mut _);
                    // SAFETY: this test owns the real picker window and keeps it hidden.
                    assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
                    window.draw(cx).clear(cx);
                    window.present();
                    assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
                    window.render_to_image()
                })
                .and_then(std::convert::identity);
            let drawn = frame
                .map(|image| {
                    let first = *image.get_pixel(0, 0);
                    let varied_pixels = image
                        .pixels()
                        .filter(|pixel| **pixel != first)
                        .take(100)
                        .count();
                    (image.width(), image.height(), varied_pixels)
                })
                .map_err(|error| error.to_string());
            let _ = result.send(drawn);
            cx.quit();
        });
    let (width, height, varied_pixels) = rendered.try_recv().unwrap().unwrap();
    assert!(
        width >= 400 && height >= 300,
        "bad render target dimensions {width}×{height}"
    );
    assert_eq!(varied_pixels, 100);
}

#[cfg(windows)]
#[gpui::test]
fn native_caption_buttons_share_the_search_box_height(cx: &mut TestAppContext) {
    let (_, cx) = setup_workspace_with(cx, fake_fs(), Arc::new(FakeShell::default()), r"C:\a");
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    for scale in [100, 125, 150] {
        for windows_style in [false, true] {
            cx.update(|window, cx| {
                SettingsStore::global(cx).update(cx, |store, cx| store.update(|s| {
                    s.native_caption = windows_style;
                    s.ui_scale = scale;
                }, cx));
                window.refresh();
            });
            cx.run_until_parked();
            let search = cx.debug_bounds("filter-box").expect("folder search box");
            for (id, glyph) in [("win-min", "win-min-glyph"), ("win-max", "win-max-glyph"), ("win-close", "win-close-glyph")] {
                let button = cx.debug_bounds(id).expect(id);
                assert_eq!(button.bottom(), search.bottom());
                if windows_style {
                    assert_eq!(button.top(), gpui::px(0.), "{id} at {scale}%");
                    let center = cx.debug_bounds(glyph).expect(glyph).center();
                    assert!((center.y - search.center().y).abs() <= gpui::px(1.));
                    assert!((center.x - button.center().x).abs() <= gpui::px(1.));
                    assert!((button.size.width - crate::caption::windows_button_width()).abs() <= gpui::px(1.));
                } else {
                    assert_eq!(button.top(), search.top());
                }
            }
            if windows_style {
                assert_eq!(cx.debug_bounds("win-close").unwrap().right(), gpui::px(1280.));
            }
        }
    }
    let at = cx.debug_bounds("this-pc-header").expect("This PC").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    let search = cx.debug_bounds("page-search").expect("This PC search box");
    for id in ["win-min", "win-max", "win-close"] {
        let button = cx.debug_bounds(id).expect(id);
        assert_eq!((button.top(), button.bottom()), (gpui::px(0.), search.bottom()), "{id} on This PC");
    }
    assert_eq!(cx.debug_bounds("win-close").unwrap().right(), gpui::px(1280.));
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows DirectX renderer"]
fn native_caption_draws_windows_glyphs_on_the_title_row_background() {
    use ::windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongW, WINDOW_STYLE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU},
    };
    let (result, observed) = flume::bounded(1);
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            let store = SettingsStore::global(cx);
            store.update(cx, |store, cx| store.update(|s| s.native_caption = true, cx));
            let _ = crate::file_dialogs::set_test_picker(cx);
            let picker = crate::app_windows::open_file_dialog_window(cx, &services(&fake_fs()), p(r"C:\a"), None).unwrap();
            let measured = gpui::AnyWindowHandle::from(picker).update(cx, |_, window, cx| -> gpui::Result<_> {
                let hwnd = HWND(crate::shell::window_ref(window).unwrap().raw() as *mut _);
                // SAFETY: this reads the style of the test's own hidden picker.
                let style = WINDOW_STYLE(unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32);
                assert!(!window.has_native_caption());
                assert!(style.contains(WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX));
                for material in [crate::settings::Material::Solid, crate::settings::Material::MicaAlt] {
                    store.update(cx, |store, cx| store.update(|s| s.material = material, cx));
                    crate::workspace::apply_theme(window, cx);
                    let move_to = |window: &mut gpui::Window, cx: &mut gpui::App, position| {
                        window.dispatch_event(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position, pressed_button: None, modifiers: gpui::Modifiers::none(),
                        }), cx);
                    };
                    move_to(window, cx, gpui::point(gpui::px(20.), gpui::px(120.)));
                    window.draw(cx).clear(cx);
                    let image = window.render_to_image()?;
                    let scale = window.scale_factor();
                    let px = |value: gpui::Pixels| (f32::from(value) * scale).round() as u32;
                    let width = crate::caption::windows_button_width();
                    let right = image.width();
                    let y = px(crate::theme::h_bar() / 2.);
                    let background = image.get_pixel(right - px(width * 3.) - 2, y);
                    // The renderer dithers flat fills by a channel level.
                    let difference = |col, row| image.get_pixel(col, row).0.iter().zip(background.0)
                        .map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0);
                    let radius = px(crate::theme::scaled_px(9.));
                    for i in [0., 1., 2.] {
                        let x = right - px(width * (i + 0.5));
                        assert!(difference(x - radius - 1, y) <= 2, "button {i} on {material:?}");
                        assert!((y-radius..=y+radius).any(|row| (x-radius..=x+radius).any(|col| difference(col, row) > 30)),
                            "missing glyph for button {i} on {material:?}");
                    }
                    for inset in [width / 2., gpui::px(2.)] {
                        let pointer = gpui::point(window.viewport_size().width - inset, crate::theme::h_bar() / 2.);
                        move_to(window, cx, pointer);
                        window.draw(cx).clear(cx);
                        let lit = window.render_to_image()?;
                        for (x, y) in [(right - px(width / 2.), 1), (image.width() - 2, y)] {
                            let [r, g, b, _] = lit.get_pixel(x, y).0;
                            assert!(r > 140 && g < 80 && b < 80, "Close hover at {x},{y}: {r},{g},{b}");
                        }
                    }
                }
                Ok(())
            }).and_then(std::convert::identity);
            let _ = result.send(measured.map_err(|e| e.to_string()));
            cx.quit();
        });
    observed.try_recv().unwrap().unwrap();
}

#[gpui::test]
fn an_archive_at_startup_loads_in_place(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive with spaces.ZIP");
    super::extract_queue::make_zip(&path, "inside.txt", "hello");
    let root = crate::archive_browser::root(&path);
    let world = super::archive_out::World::new();
    let remotes = Arc::clone(&world.remotes);
    let fs = arke_remote::RoutingFs::new(Arc::new(arke_core::RealFs), Arc::clone(&remotes));
    let services = Services {
        fs: Arc::new(fs.with_archives(world.archives())),
        shell: Arc::new(world.system()),
        remotes,
    };
    no_window_yet(cx);

    let window = cx.update(|cx| {
        assert!(crate::app_windows::open_explorer(
            cx,
            &services,
            Some(root.clone()),
            None,
            Instant::now(),
        ));
        let window = crate::app_windows::last_window(cx).unwrap();
        let view = window.read(cx).unwrap().active_view().read(cx);
        assert_eq!(view.display_path(), Some(root.as_path()));
        assert!(view.show_loading);
        window
    });

    let view = loaded_view(cx, window, &root.to_string_lossy());
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.show_loading);
        assert_eq!(view_names(view), ["inside.txt"]);
    });
    assert_eq!(workspaces(cx).len(), 1);
}

/// Past the moment the windows opened behind the front one are up and it came forward again.
fn settle(cx: &mut TestAppContext) {
    cx.run_until_parked();
    cx.executor()
        .advance_clock(crate::app_windows::BEHIND_SETTLE + Duration::from_millis(50));
    cx.run_until_parked();
}

/// The window whose first tab shows `first`.
fn window_on(cx: &mut TestAppContext, first: &str) -> gpui::WindowHandle<Workspace> {
    workspaces(cx)
        .into_iter()
        .find(|w| tabs_of(*w, cx).first() == Some(&Some(p(first))))
        .unwrap_or_else(|| panic!("no window on {first}"))
}

fn last_active(cx: &mut TestAppContext) -> Option<gpui::AnyWindowHandle> {
    cx.update(|cx| {
        cx.try_global::<crate::workspace::LastActiveWindow>()
            .and_then(|l| l.0)
    })
}

/// "Last tabs" and a last session of two windows: one on `C:\a` and `C:\b` (used last), one on
/// `C:\c`.
fn two_saved_windows(cx: &mut TestAppContext, single_window: bool) {
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        s.single_window = single_window;
        s.session_windows = vec![
            saved_window(&[r"C:\a", r"C:\b"], None),
            saved_window(&[r"C:\c"], None),
        ];
    });
}

fn active_tab(window: gpui::WindowHandle<Workspace>, cx: &mut TestAppContext) -> Option<PathBuf> {
    cx.update(|cx| {
        let ws = window.read(cx).unwrap();
        ws.active_view()
            .read(cx)
            .display_path()
            .map(Path::to_path_buf)
    })
}

fn saved_window(paths: &[&str], place: Option<WindowPlace>) -> SessionWindow {
    SessionWindow {
        session: Session {
            workspace: None,
            tabs: paths.iter().map(|path| tab(path)).collect(),
            active: 0,
            other: serde_json::Map::new(),
        },
        place,
        taskbar: None,
    }
}

/// A folder from another program, a second `arke.exe <folder>` or Win+E while a window is open:
/// a tab in that window, no second window.
#[gpui::test]
fn single_window_mode_opens_what_comes_from_outside_as_tabs(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.start_location = StartLocation::HomePage);
    let services = services(&fs);
    let window = workspaces(cx)[0];

    let handled = cx.update(|cx| {
        crate::open_request::handle_open(
            cx,
            &services,
            request(Some(r"C:\b"), false),
            Instant::now(),
        )
    });
    assert!(handled);
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 1, "no second window");
    assert_eq!(tabs_of(window, cx), [Some(p(r"C:\a")), Some(p(r"C:\b"))]);

    // Win+E or Arke started again: a tab on Home, where new windows open.
    let handled = cx.update(|cx| {
        crate::open_request::handle_open(cx, &services, request(None, false), Instant::now())
    });
    assert!(handled);
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 1, "still one window");
    assert_eq!(tabs_of(window, cx).len(), 3);
    assert_eq!(page_of(window, cx), Some(t!("home.title").into_owned()));

    // "Open in new window" is a window all the same.
    let handled = cx.update(|cx| {
        crate::open_request::handle_open(
            cx,
            &services,
            request(Some(r"C:\c"), true),
            Instant::now(),
        )
    });
    assert!(handled);
    cx.run_until_parked();
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 2, "a window of its own");
    assert_eq!(tabs_of(windows[1], cx), [Some(p(r"C:\c"))]);
    assert_eq!(
        tabs_of(window, cx).len(),
        3,
        "the first window keeps its tabs"
    );
}

/// Single window mode off: as before, each folder from outside gets a window of its own.
#[gpui::test]
fn with_single_window_off_each_folder_gets_a_window(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    let handled = cx.update(|cx| {
        crate::open_request::handle_open(
            cx,
            &services,
            request(Some(r"C:\b"), false),
            Instant::now(),
        )
    });
    assert!(handled);
    cx.run_until_parked();
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 2);
    assert_eq!(tabs_of(windows[0], cx), [Some(p(r"C:\a"))]);
    assert_eq!(tabs_of(windows[1], cx), [Some(p(r"C:\b"))]);
}

/// What "Open folders in Arke" asks for: from the early path (File Explorer's launcher ended) or
/// from the watcher (a File Explorer window).
fn taken_over(path: &str, select: &[&str], early: bool) -> crate::platform::takeover::OpenRequest {
    let (reply, _) = flume::bounded(1);
    crate::platform::takeover::OpenRequest {
        target: arke_core::takeover::Target::Folder(p(path)),
        select: select.iter().map(|name| (*name).to_owned()).collect(),
        explorer_thread: 0,
        early,
        unchecked: false,
        reply,
        explorer_kept: Arc::default(),
    }
}

fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The window `open` made, among those not in `before`.
fn opened_window(
    cx: &mut TestAppContext,
    before: &[gpui::WindowId],
    open: impl FnOnce(&mut TestAppContext) -> bool,
) -> gpui::WindowHandle<Workspace> {
    assert!(open(cx));
    cx.run_until_parked();
    workspaces(cx)
        .into_iter()
        .find(|w| !before.contains(&w.window_id()))
        .expect("a window of its own")
}

fn window_ids(cx: &TestAppContext) -> Vec<gpui::WindowId> {
    workspaces(cx).iter().map(|w| w.window_id()).collect()
}

/// The active list of `window`, once it shows `path`.
fn loaded_view(
    cx: &mut TestAppContext,
    window: gpui::WindowHandle<Workspace>,
    path: &str,
) -> Entity<Explorer> {
    let view = cx.update(|cx| window.read(cx).unwrap().active_view().clone());
    let done = loaded(path);
    until(cx, path, |cx| cx.update(|cx| done(view.read(cx))));
    view
}

fn selection(cx: &mut TestAppContext, view: &Entity<Explorer>) -> Vec<String> {
    cx.update(|cx| selected_names(view.read(cx)))
}

/// #285, single window mode off: the folder the early path opened gets a window. A File Explorer
/// window on it that comes anyway (its launcher had handed it over already) shows in that tab with
/// its selection instead of in a window of its own, once: the next one opens as any other. A tab
/// that went elsewhere keeps no mark, even once it is back.
#[gpui::test]
fn a_late_explorer_window_uses_the_early_tab_once(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    let open = |cx: &mut TestAppContext, request: crate::platform::takeover::OpenRequest| {
        cx.update(|cx| crate::open_request::open_taken_over(cx, &services, &request))
    };

    let before = window_ids(cx);
    let early = opened_window(cx, &before, |cx| open(cx, taken_over(r"C:\b", &[], true)));
    let view = loaded_view(cx, early, r"C:\b");

    // The window comes anyway, with the item selected.
    assert!(open(cx, taken_over(r"C:\b", &["file_000000.txt"], false)));
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 2, "no window of its own");
    assert_eq!(tabs_of(early, cx), [Some(p(r"C:\b"))], "no second tab");
    until(cx, "the window's selection", |cx| {
        cx.update(|cx| selected_names(view.read(cx)) == ["file_000000.txt"])
    });
    // The mark is used up: the next window on it opens as usual.
    assert!(open(cx, taken_over(r"C:\b", &[], false)));
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 3, "a window as usual");

    // A tab that goes elsewhere loses its mark, even once it is back.
    let before = window_ids(cx);
    let early = opened_window(cx, &before, |cx| open(cx, taken_over(r"C:\c", &[], true)));
    let view = loaded_view(cx, early, r"C:\c");
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.navigate(p(r"C:\d"), arke_core::NavKind::New, cx);
        });
    });
    let _ = loaded_view(cx, early, r"C:\d");
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.navigate(p(r"C:\c"), arke_core::NavKind::New, cx);
        });
    });
    let _ = loaded_view(cx, early, r"C:\c");
    assert!(open(cx, taken_over(r"C:\c", &[], false)));
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 5, "not marked any more");
}

/// #285: two quick `explorer.exe C:\b`, both launchers ended, the second just too late, so its
/// window comes anyway. Each launch has a window, and the late window goes to the second's (the
/// newest mark), not the first's: no duplicate. Each mark is used once.
#[gpui::test]
fn two_quick_launches_each_get_their_own_merge(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    let open = |cx: &mut TestAppContext, request: crate::platform::takeover::OpenRequest| {
        cx.update(|cx| crate::open_request::open_taken_over(cx, &services, &request))
    };

    let before = window_ids(cx);
    let one = opened_window(cx, &before, |cx| open(cx, taken_over(r"C:\b", &[], true)));
    let before = window_ids(cx);
    let two = opened_window(cx, &before, |cx| open(cx, taken_over(r"C:\b", &[], true)));
    let one_view = loaded_view(cx, one, r"C:\b");
    let two_view = loaded_view(cx, two, r"C:\b");
    assert_eq!(workspaces(cx).len(), 3);

    // The second launch's window, with its item selected: the newest mark.
    assert!(open(cx, taken_over(r"C:\b", &["file_000000.txt"], false)));
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 3, "no duplicate");
    until(cx, "the second tab's selection", |cx| {
        cx.update(|cx| selected_names(two_view.read(cx)) == ["file_000000.txt"])
    });
    assert!(
        selection(cx, &one_view).is_empty(),
        "the first tab untouched"
    );

    // One more on it goes to the first launch's tab, whose mark is left; then none are.
    assert!(open(cx, taken_over(r"C:\b", &["file_000000.txt"], false)));
    cx.run_until_parked();
    assert_eq!(workspaces(cx).len(), 3);
    until(cx, "the first tab's selection", |cx| {
        cx.update(|cx| selected_names(one_view.read(cx)) == ["file_000000.txt"])
    });
    assert!(open(cx, taken_over(r"C:\b", &[], false)));
    cx.run_until_parked();
    assert_eq!(
        workspaces(cx).len(),
        4,
        "every mark used: a window as usual"
    );
}

/// A network folder the early path took without looking (#285), with the receiver of its answer.
fn unchecked(
    path: &str,
) -> (
    crate::platform::takeover::OpenRequest,
    flume::Receiver<bool>,
) {
    let (reply, answer) = flume::bounded(1);
    let request = crate::platform::takeover::OpenRequest {
        target: arke_core::takeover::Target::Folder(p(path)),
        select: Vec::new(),
        explorer_thread: 0,
        early: true,
        unchecked: true,
        reply,
        explorer_kept: Arc::default(),
    };
    (request, answer)
}

/// Arke's answer to a request, once it comes.
fn answer(cx: &mut TestAppContext, reply: &flume::Receiver<bool>) -> bool {
    let mut got = None;
    until(cx, "Arke's answer", |_| {
        got = got.or_else(|| reply.try_recv().ok());
        got.is_some()
    });
    got.unwrap_or_default()
}

/// #285: a network folder the early path took without looking is checked first. A folder opens
/// as usual and is answered `true`; a missing folder or a file opens nothing and is answered
/// `false` (File Explorer gets it back); one nobody waits for any more opens nothing.
#[gpui::test]
fn an_unchecked_folder_opens_only_once_it_is_found(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);

    for missing in [r"C:\missing", r"C:\b\file_000000.txt"] {
        let (request, reply) = unchecked(missing);
        cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, request));
        assert!(!answer(cx, &reply), "{missing}: given back");
        settle(cx);
        assert_eq!(workspaces(cx).len(), 1, "{missing}: nothing opened");
    }

    // Nobody waits any more: File Explorer has it already.
    let (request, reply) = unchecked(r"C:\c");
    drop(reply);
    cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, request));
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(workspaces(cx).len(), 1, "not opened behind File Explorer");

    let before = window_ids(cx);
    let (request, reply) = unchecked(r"C:\b");
    cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, request));
    assert!(answer(cx, &reply), "found and opened");
    let window = opened_window(cx, &before, |_| true);
    let _ = loaded_view(cx, window, r"C:\b");
    assert_eq!(workspaces(cx).len(), 2);
}

/// The forum report: with two windows open, the second one's tabs no longer replace the
/// first's. Each window is saved; closing one of several drops it, closing the last keeps it.
#[gpui::test]
fn every_open_window_is_saved_and_closing_one_drops_only_it(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (_, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    cx.update(|cx| {
        crate::open_request::handle_open(
            cx,
            &services,
            request(Some(r"C:\b"), true),
            Instant::now(),
        )
    });
    cx.run_until_parked();
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 2);
    // A tab more in the first window changes only its part of the session.
    windows[0]
        .update(cx, |ws, window, cx| {
            ws.open_tab(p(r"C:\c"), 1, true, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let saved = saved_windows(cx);
    assert_eq!(saved.len(), 2, "{saved:?}");
    let tabs = |w: &SessionWindow| -> Vec<PathBuf> {
        w.session.tabs.iter().map(|t| t.panes[0].clone()).collect()
    };
    let mut all: Vec<Vec<PathBuf>> = saved.iter().map(tabs).collect();
    all.sort();
    assert_eq!(all, [vec![p(r"C:\a"), p(r"C:\c")], vec![p(r"C:\b")]]);
    assert!(
        saved.iter().all(|w| w.place.is_some()),
        "each window's place"
    );

    // Closing one of the two: the other is the session.
    windows[1]
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(saved_firsts(cx), [p(r"C:\a")]);
    // Closing the last one keeps it for the next start.
    windows[0]
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(workspaces(cx).is_empty());
    assert_eq!(saved_firsts(cx), [p(r"C:\a")]);
    let session = cx.update(|cx| SettingsStore::global(cx).read(cx).settings.session.clone());
    assert_eq!(session.tabs.len(), 2, "what older versions read too");
}

/// "New windows open to: Last tabs" brings back every window of the last session, each with its
/// tabs, the one used last in front.
#[gpui::test]
fn last_tabs_restores_every_window(cx: &mut TestAppContext) {
    let fs = fake_fs();
    arke_core::fs::mark_ui_thread();
    rust_i18n::set_locale("en");
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::text_input::bind_keys(cx);
        crate::explorer::bind_keys(cx);
        crate::workspace::bind_keys(cx);
    });
    let place = WindowPlace {
        x: 40.,
        y: 50.,
        width: 900.,
        height: 700.,
        maximized: false,
        other: serde_json::Map::new(),
    };
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        s.session_windows = vec![
            saved_window(&[r"C:\a", r"C:\b"], None),
            saved_window(&[r"C:\c"], Some(place)),
            saved_window(&[r"C:\d"], None),
        ];
    });
    let services = services(&fs);
    let opened = cx
        .update(|cx| crate::app_windows::open_explorer(cx, &services, None, None, Instant::now()));
    assert!(opened);
    settle(cx);
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 3, "every window comes back");
    let mut all: Vec<Vec<Option<PathBuf>>> = windows.iter().map(|w| tabs_of(*w, cx)).collect();
    all.sort();
    assert_eq!(
        all,
        [
            vec![Some(p(r"C:\a")), Some(p(r"C:\b"))],
            vec![Some(p(r"C:\c"))],
            vec![Some(p(r"C:\d"))],
        ]
    );
    // Saved again in the same order, the front window first.
    assert_eq!(saved_firsts(cx), [p(r"C:\a"), p(r"C:\c"), p(r"C:\d")]);
    let saved = saved_windows(cx);
    assert_eq!(
        saved[1].place.as_ref().map(|p| (p.x, p.width)),
        Some((40., 900.))
    );
}

/// Settings read only after the first window opened (a slow disk): that window takes the window
/// used last and the others open beside it then.
#[gpui::test]
fn last_tabs_restores_every_window_when_settings_arrive_late(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = {
        arke_core::fs::mark_ui_thread();
        rust_i18n::set_locale("en");
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::text_input::bind_keys(cx);
            crate::explorer::bind_keys(cx);
            crate::workspace::bind_keys(cx);
        });
        let services = services(&fs);
        cx.add_window_view(move |window, cx| {
            Workspace::new(
                services,
                p(r"C:\a"),
                true,
                None,
                None,
                Instant::now(),
                window,
                cx,
            )
        })
    };
    let cx = &mut vcx.cx;
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        s.session_windows = vec![
            saved_window(&[r"C:\b", r"C:\c"], None),
            saved_window(&[r"C:\d"], None),
        ];
    });
    settle(cx);
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 2);
    assert_eq!(
        cx.update(|cx| windows[0].read(cx).unwrap().active_view().entity_id()),
        cx.update(|cx| ws.read(cx).active_view().entity_id()),
        "the window that was open took the window used last"
    );
    assert_eq!(
        tabs_of(windows[0], cx),
        [Some(p(r"C:\b")), Some(p(r"C:\c"))]
    );
    assert_eq!(tabs_of(windows[1], cx), [Some(p(r"C:\d"))]);
    assert_eq!(saved_firsts(cx), [p(r"C:\b"), p(r"C:\d")]);
}

/// Where the first window goes once settings that were slow to read arrive: where the last window
/// was, whatever it opens on. Read in time, it opened there and nothing moves it.
#[gpui::test]
fn a_window_opened_before_the_settings_goes_where_the_last_one_was(cx: &mut TestAppContext) {
    let at = |x: f32| WindowPlace {
        x,
        y: 50.,
        width: 900.,
        height: 700.,
        maximized: true,
        other: serde_json::Map::new(),
    };
    let fs = fake_fs();
    no_window_yet(cx);
    let open = |cx: &mut TestAppContext| {
        let services = services(&fs);
        assert!(cx.update(|cx| crate::app_windows::open_explorer(
            cx,
            &services,
            None,
            None,
            Instant::now()
        )));
        workspaces(cx)[0]
    };
    // Not run until parked: the window hasn't looked at the settings yet.
    let late = open(cx);
    let goes = |cx: &mut TestAppContext, window: gpui::WindowHandle<Workspace>, asked, start| {
        let mut saved = crate::settings::Settings {
            window: Some(at(40.)),
            session_windows: vec![saved_window(&[r"C:\a"], Some(at(80.)))],
            single_window: true,
            ..Default::default()
        };
        let place = |saved: &crate::settings::Settings, cx: &mut TestAppContext| {
            cx.update(|cx| {
                let ws = window.read(cx).unwrap();
                ws.place_on_reading(asked, start, saved, cx).map(|p| p.x)
            })
        };
        let single = place(&saved, cx);
        saved.single_window = false;
        (single, place(&saved, cx))
    };
    let (home, session) = (StartLocation::HomePage, StartLocation::LastSession);
    assert_eq!(goes(cx, late, false, home), (Some(40.), Some(40.)));
    assert_eq!(goes(cx, late, true, home), (Some(40.), Some(40.)));
    assert_eq!(goes(cx, late, false, session), (Some(80.), Some(80.)));
    assert_eq!(
        goes(cx, late, true, session),
        (Some(80.), Some(40.)),
        "a window of its own for the folder asked for"
    );
    settings(cx, |_| {});
    settle(cx);
    window_close(cx);
    let in_time = open(cx);
    assert_eq!(goes(cx, in_time, false, home), (None, None));
    assert_eq!(goes(cx, in_time, true, home), (None, None));
}

/// #1185: each window opened after the first is a step to the lower right of the one in use, in the
/// remembered size, not in the middle of the main screen.
#[gpui::test]
fn each_later_window_opens_a_step_beside_the_one_in_use(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.window = Some(WindowPlace {
            x: 40.,
            y: 50.,
            width: 900.,
            height: 700.,
            maximized: false,
            other: serde_json::Map::new(),
        });
    });
    let services = services(&fs);
    let mut places = Vec::new();
    for _ in 0..3 {
        let before = workspaces(cx);
        assert!(cx.update(|cx| crate::app_windows::open_explorer(
            cx,
            &services,
            Some(p(r"C:\a")),
            None,
            Instant::now()
        )));
        settle(cx);
        let opened = workspaces(cx)
            .into_iter()
            .find(|w| !before.contains(w))
            .unwrap();
        let bounds = opened
            .update(cx, |_, window, _| window.bounds())
            .unwrap()
            .map(f32::from);
        places.push((
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            bounds.size.height,
        ));
    }
    assert_eq!(
        places,
        [
            (40., 50., 900., 700.),
            (72., 82., 900., 700.),
            (104., 114., 900., 700.)
        ]
    );
}

/// "Show in folder" or "Open folder with Arke" while Arke isn't running: the first window opens
/// on a folder, and the last session comes back all the same, the folder a tab of the window used
/// last. It used to open alone and save itself over the session.
#[gpui::test]
fn a_folder_from_outside_with_no_window_brings_back_the_last_session(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    two_saved_windows(cx, true);
    let services = services(&fs);
    let handled = cx.update(|cx| {
        crate::open_request::handle_open(
            cx,
            &services,
            request(Some(r"C:\d"), false),
            Instant::now(),
        )
    });
    assert!(handled);
    settle(cx);
    assert_eq!(workspaces(cx).len(), 2);
    let front = window_on(cx, r"C:\a");
    assert_eq!(
        tabs_of(front, cx),
        [Some(p(r"C:\a")), Some(p(r"C:\b")), Some(p(r"C:\d"))]
    );
    assert_eq!(active_tab(front, cx), Some(p(r"C:\d")));
    assert_eq!(tabs_of(window_on(cx, r"C:\c"), cx), [Some(p(r"C:\c"))]);
    assert_eq!(last_active(cx), Some(front.into()));
    assert_eq!(saved_firsts(cx), [p(r"C:\a"), p(r"C:\c")]);
}

/// Single window mode off: the folder gets a window of its own, in front of the last session's.
#[gpui::test]
fn with_single_window_off_the_folder_opens_in_front_of_the_last_session(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    two_saved_windows(cx, false);
    let services = services(&fs);
    let opened = cx.update(|cx| {
        crate::app_windows::open_explorer(cx, &services, Some(p(r"C:\d")), None, Instant::now())
    });
    assert!(opened);
    settle(cx);
    assert_eq!(workspaces(cx).len(), 3);
    let asked = window_on(cx, r"C:\d");
    assert_eq!(tabs_of(asked, cx), [Some(p(r"C:\d"))]);
    assert_eq!(
        tabs_of(window_on(cx, r"C:\a"), cx),
        [Some(p(r"C:\a")), Some(p(r"C:\b"))]
    );
    assert_eq!(last_active(cx), Some(asked.into()));
    assert_eq!(saved_firsts(cx), [p(r"C:\d"), p(r"C:\a"), p(r"C:\c")]);
}

/// Win+E (File Explorer's Home) with no window open is Arke starting: the last session, without
/// a Home tab beside it.
#[gpui::test]
fn win_e_with_no_window_open_brings_back_the_last_session(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    two_saved_windows(cx, true);
    let services = services(&fs);
    let home = OpenRequest {
        page: Some(crate::instance::Page::Home),
        ..request(None, false)
    };
    let handled =
        cx.update(|cx| crate::open_request::handle_open(cx, &services, home, Instant::now()));
    assert!(handled);
    settle(cx);
    assert_eq!(workspaces(cx).len(), 2);
    let front = window_on(cx, r"C:\a");
    assert_eq!(tabs_of(front, cx), [Some(p(r"C:\a")), Some(p(r"C:\b"))]);
    assert_eq!(page_of(front, cx), None);
    assert_eq!(saved_firsts(cx), [p(r"C:\a"), p(r"C:\c")]);
}

/// The "Search this PC" key with no window open, new windows opening to Home: the window opens on
/// the search with the cursor in its box, and Home doesn't open over it once the window is up
/// (#708).
#[gpui::test]
fn the_search_key_with_no_window_open_types_into_the_search(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| s.start_location = StartLocation::HomePage);
    let services = services(&fs);
    cx.update(|cx| crate::open_request::bring_forward_to_search(cx, &services));
    settle(cx);
    let window = workspaces(cx)[0];
    assert_eq!(page_of(window, cx), None, "Home opened over the search");
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    assert!(super::search::in_search_box(&mut vcx));
}

/// The first window opened on a folder before the settings were read (a slow disk): once they
/// are, the last session comes back around it instead of being saved over.
#[gpui::test]
fn a_folder_opened_before_the_settings_are_read_keeps_the_last_session(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    let services = services(&fs);
    let opened = cx.update(|cx| {
        crate::app_windows::open_explorer(cx, &services, Some(p(r"C:\d")), None, Instant::now())
    });
    assert!(opened);
    cx.run_until_parked();
    let window = workspaces(cx)[0];
    two_saved_windows(cx, true);
    settle(cx);
    assert_eq!(workspaces(cx).len(), 2);
    assert_eq!(
        tabs_of(window, cx),
        [Some(p(r"C:\a")), Some(p(r"C:\b")), Some(p(r"C:\d"))]
    );
    assert_eq!(
        active_tab(window, cx),
        Some(p(r"C:\d")),
        "the folder in front"
    );
    assert_eq!(tabs_of(window_on(cx, r"C:\c"), cx), [Some(p(r"C:\c"))]);
    assert_eq!(saved_firsts(cx), [p(r"C:\a"), p(r"C:\c")]);
}

/// Windows activates a maximized window when it shows it, even one opened behind, a moment after
/// it opened. The window used last still ends up in front, and first in the session.
#[gpui::test]
fn the_front_window_stays_in_front_when_windows_behind_activate(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    // What `ShowWindowAsync(SW_MAXIMIZE)` does to every window: activates it a little later.
    cx.update(|cx| {
        cx.observe_new(|_: &mut Workspace, window, cx| {
            let Some(window) = window else {
                return;
            };
            cx.spawn_in(window, async move |_, cx| {
                let _ = cx.update(|window, _| window.activate_window());
            })
            .detach();
        })
        .detach();
    });
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        s.session_windows = vec![
            saved_window(&[r"C:\a"], None),
            saved_window(&[r"C:\b"], None),
            saved_window(&[r"C:\c"], None),
        ];
    });
    let services = services(&fs);
    cx.update(|cx| crate::app_windows::open_explorer(cx, &services, None, None, Instant::now()));
    settle(cx);
    let front = window_on(cx, r"C:\a");
    assert_eq!(last_active(cx), Some(front.into()));
    assert_eq!(saved_firsts(cx), [p(r"C:\a"), p(r"C:\b"), p(r"C:\c")]);
}

/// The last session's windows open in the order they had in the taskbar, the one used last ends up
/// in front, and both orders are saved again as they were, so the next start is the same (#1730).
/// They used to open by last use, which turned the taskbar around at every restart.
#[gpui::test]
fn restored_windows_keep_their_order_in_the_taskbar(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    let at = |taskbar: u32, path: &str| SessionWindow {
        taskbar: Some(taskbar),
        ..saved_window(&[path], None)
    };
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        // Used last first: c, a, b. In the taskbar: a, b, c.
        s.session_windows = vec![at(2, r"C:\c"), at(0, r"C:\a"), at(1, r"C:\b")];
    });
    let services = services(&fs);
    cx.update(|cx| crate::app_windows::open_explorer(cx, &services, None, None, Instant::now()));
    settle(cx);
    let opened: Vec<Vec<Option<PathBuf>>> =
        workspaces(cx).into_iter().map(|w| tabs_of(w, cx)).collect();
    assert_eq!(
        opened,
        [
            vec![Some(p(r"C:\a"))],
            vec![Some(p(r"C:\b"))],
            vec![Some(p(r"C:\c"))],
        ],
        "opened in the taskbar's order"
    );
    let front = window_on(cx, r"C:\c");
    assert_eq!(last_active(cx), Some(front.into()), "the one used last");
    assert_eq!(saved_firsts(cx), [p(r"C:\c"), p(r"C:\a"), p(r"C:\b")]);
    let taskbar: Vec<Option<u32>> = saved_windows(cx).iter().map(|w| w.taskbar).collect();
    assert_eq!(taskbar, [Some(2), Some(0), Some(1)]);
}

/// A second `arke.exe` waits for its answer for 2 s, then opens a window of its own: the request
/// that restores the session is answered once the front window is up, the others open after, and
/// at most 20 come back.
#[gpui::test]
fn restoring_answers_after_the_front_window_and_opens_at_most_twenty(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.start_location = StartLocation::LastSession;
        s.session_windows = (0..25)
            .map(|i| saved_window(&[[r"C:\a", r"C:\b", r"C:\c"][i % 3]], None))
            .collect();
    });
    let services = services(&fs);
    let handled = cx.update(|cx| {
        crate::open_request::handle_open(cx, &services, request(None, false), Instant::now())
    });
    assert!(handled);
    assert_eq!(
        workspaces(cx).len(),
        1,
        "answered with only the front window open"
    );
    settle(cx);
    assert_eq!(workspaces(cx).len(), crate::settings::RESTORED_WINDOWS_MAX);
}

fn settings_file(name: &str, json: &str) -> (PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("arke-{name}-"))
        .tempdir()
        .unwrap();
    let path = guard.path().join("settings.json");
    std::fs::write(&path, json).unwrap();
    (path, guard)
}

/// The settings file read slowly (%APPDATA% on a network share): a folder visited and Arke
/// quitting before it is read leave the file as it was, instead of the defaults.
#[gpui::test]
fn nothing_is_written_before_the_settings_file_is_read(cx: &mut TestAppContext) {
    let saved = r#"{"show_hidden": true, "recent": ["C:\\old"]}"#;
    let (path, _guard) = settings_file("unread", saved);
    let store = cx.update(|cx| SettingsStore::reading_slowly(path.clone(), cx));
    store.update(cx, |s, cx| {
        s.update(|st| st.remember(Path::new(r"C:\new")), cx);
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    // A write would run on a thread of its own.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    cx.quit();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

/// Folders visited before the file was read join it, and are written even when Arke quits right
/// after (the write at quit is for a change newer than any written).
#[gpui::test]
fn folders_visited_before_the_file_is_read_are_written_with_it(cx: &mut TestAppContext) {
    let (path, _guard) = settings_file("late", r#"{"show_hidden": true, "recent": ["C:\\old"]}"#);
    let store = cx.update(|cx| SettingsStore::reading_slowly(path.clone(), cx));
    store.update(cx, |s, cx| {
        s.update(|st| st.remember(Path::new(r"C:\new")), cx);
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    store.update(cx, |s, cx| s.finish_reading(&path, cx));
    cx.quit();
    let deadline = Instant::now() + Duration::from_secs(10);
    let written = loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if text.contains("new") {
            break text;
        }
        assert!(Instant::now() < deadline, "not written: {text}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let written: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(written["show_hidden"], true, "{written}");
    assert_eq!(
        written["recent"],
        serde_json::json!([r"C:\new", r"C:\old"]),
        "{written}"
    );
}

/// #1107: a tab pinned in the window, which is then closed, comes back in the next window with
/// "The last folder" as the start location, in single window mode, and so after every close.
#[gpui::test]
fn a_tab_pinned_then_closed_with_the_window_comes_back(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.start_location = StartLocation::LastFolder;
        s.single_window = true;
    });
    let services = services(&fs);
    let open = |cx: &mut TestAppContext, at: Option<&str>| {
        assert!(cx.update(|cx| crate::app_windows::open_explorer(
            cx,
            &services,
            at.map(p),
            None,
            Instant::now()
        )));
        settle(cx);
        workspaces(cx)[0]
    };
    let window = open(cx, Some(r"C:\a"));
    window
        .update(cx, |ws, window, cx| {
            ws.open_tab(p(r"C:\b"), 1, true, window, cx);
        })
        .unwrap();
    settle(cx);
    // The last folder is remembered once a folder lands, from a listing on a thread of its own
    // that parking doesn't wait for: closed before then, it is still a's, or none at all.
    loaded_view(cx, window, r"C:\b");
    window.update(cx, |ws, _, cx| ws.toggle_pin(1, cx)).unwrap();
    settle(cx);
    for round in 0..2 {
        let _ = window_close(cx);
        assert!(workspaces(cx).is_empty());
        let reopened = open(cx, None);
        let tabs = tabs_of(reopened, cx);
        // The last folder is the pinned tab's: one tab, pinned.
        assert_eq!(tabs, [Some(p(r"C:\b"))], "round {round}");
        cx.update(|cx| {
            let ws = reopened.read(cx).unwrap();
            assert!(
                pinned_tabs(ws, cx).contains(&true),
                "round {round}: still pinned"
            );
        });
    }
    // The last folder is another one: it opens beside the pinned tab, which stays in front.
    window_close(cx);
    settings(cx, |s| s.recent.insert(0, p(r"C:\c")));
    let reopened = open(cx, None);
    assert_eq!(
        tabs_of(reopened, cx),
        [Some(p(r"C:\b")), Some(p(r"C:\c"))],
        "the pinned tab, then the last folder"
    );
}

/// Closes every window, as their close buttons do.
fn window_close(cx: &mut TestAppContext) -> usize {
    let windows = workspaces(cx);
    for window in &windows {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
    settle(cx);
    windows.len()
}

/// A saved window whose tabs are the given folders, the ones in `pinned` pinned.
fn saved_window_with_pins(paths: &[&str], pinned: &[&str]) -> SessionWindow {
    SessionWindow {
        session: Session {
            workspace: None,
            tabs: paths
                .iter()
                .map(|path| SessionTab {
                    pinned: pinned.contains(path),
                    ..tab(path)
                })
                .collect(),
            active: 0,
            other: serde_json::Map::new(),
        },
        place: None,
        taskbar: None,
    }
}

/// Pinned tabs come back like a browser's even when the start location is not "Last tabs" (#298):
/// pinned, in their order, in front of the usual start tab, which is the active one.
#[gpui::test]
fn pinned_tabs_come_back_when_last_tabs_is_off(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.start_location = StartLocation::Home;
        s.session_windows = vec![saved_window_with_pins(
            &[r"C:\a", r"C:\b", r"C:\c"],
            &[r"C:\a", r"C:\c"],
        )];
    });
    let services = services(&fs);
    assert!(cx.update(|cx| crate::app_windows::open_explorer(
        cx,
        &services,
        None,
        None,
        Instant::now()
    )));
    settle(cx);
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 1, "only the window of the start location");
    let window = windows[0];
    let tabs = tabs_of(window, cx);
    assert_eq!(tabs.len(), 3, "two pinned tabs and the start tab: {tabs:?}");
    assert_eq!(tabs[..2], [Some(p(r"C:\a")), Some(p(r"C:\c"))]);
    // The unpinned tab stays closed.
    assert!(!tabs.contains(&Some(p(r"C:\b"))));
    cx.update(|cx| {
        let ws = window.read(cx).unwrap();
        assert_eq!(pinned_tabs(ws, cx), [true, true, false]);
        assert_eq!(ws.active, 2, "the start tab is the active one");
    });
}

/// Opened on a folder (Win+E with Arke as the default, "Open in Arke"), the pinned tabs come back
/// in front of it too, and the folder asked for is the active tab (#298).
#[gpui::test]
fn pinned_tabs_come_back_around_a_folder_asked_for(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.start_location = StartLocation::Home;
        s.session_windows = vec![saved_window_with_pins(
            &[r"C:\a", r"C:\b", r"C:\c"],
            &[r"C:\a", r"C:\c"],
        )];
    });
    let services = services(&fs);
    let opened = cx.update(|cx| {
        crate::app_windows::open_explorer(cx, &services, Some(p(r"C:\d")), None, Instant::now())
    });
    assert!(opened);
    settle(cx);
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 1);
    let window = windows[0];
    let tabs = tabs_of(window, cx);
    assert_eq!(
        tabs,
        [Some(p(r"C:\a")), Some(p(r"C:\c")), Some(p(r"C:\d"))],
        "pinned tabs, then the folder asked for"
    );
    cx.update(|cx| {
        let ws = window.read(cx).unwrap();
        assert_eq!(pinned_tabs(ws, cx), [true, true, false]);
        assert_eq!(ws.active, 2, "the folder asked for is the active tab");
    });
}

/// Without a pinned tab in the last session, the start location alone decides, as before.
#[gpui::test]
fn no_pinned_tabs_leaves_the_start_alone(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| {
        s.start_location = StartLocation::Home;
        s.session_windows = vec![saved_window(&[r"C:\a", r"C:\b"], None)];
    });
    let services = services(&fs);
    assert!(cx.update(|cx| crate::app_windows::open_explorer(
        cx,
        &services,
        None,
        None,
        Instant::now()
    )));
    settle(cx);
    let windows = workspaces(cx);
    assert_eq!(windows.len(), 1);
    assert_eq!(tabs_of(windows[0], cx).len(), 1);
}

/// A pinned tab is saved in the session whatever the start location is, so the next start can
/// bring it back.
#[gpui::test]
fn a_pinned_tab_is_saved_when_last_tabs_is_off(cx: &mut TestAppContext) {
    let fs = fake_fs();
    no_window_yet(cx);
    settings(cx, |s| s.start_location = StartLocation::Home);
    let services = services(&fs);
    assert!(cx.update(|cx| crate::app_windows::open_explorer(
        cx,
        &services,
        None,
        None,
        Instant::now()
    )));
    settle(cx);
    let window = workspaces(cx)[0];
    window
        .update(cx, |ws, window, cx| {
            ws.open_tab(p(r"C:\a"), 1, true, window, cx);
            ws.toggle_pin(1, cx);
        })
        .unwrap();
    settle(cx);
    // The next start brings that tab back.
    let pinned = cx.update(|cx| {
        SettingsStore::global(cx)
            .read(cx)
            .settings
            .last_pinned_tabs()
    });
    assert_eq!(
        pinned
            .tabs
            .iter()
            .map(|t| t.panes.clone())
            .collect::<Vec<_>>(),
        [vec![p(r"C:\a")]]
    );
}

/// The emailed log (#913's kind): `.custom` files set to open with Arke. Arke started with one shows it
/// selected in its folder and says why it doesn't open it, instead of handing it back to Windows,
/// which started Arke with it again every 130 ms, a window each time. A file of another type still
/// opens with its program.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn a_file_that_opens_with_arke_is_shown_not_handed_back(cx: &mut TestAppContext) {
    let fs = fake_fs();
    fs.insert_dir(r"C:\dl", vec![file("w.custom", 1), file("n.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    shell.arke_types.lock().push("custom".to_owned());
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = Services {
        fs: Arc::clone(&fs) as Arc<dyn arke_core::fs::Fs>,
        shell: Arc::clone(&shell) as Arc<dyn crate::shell::Shell>,
        remotes: crate::remote_shell::test_remotes(),
    };
    let open = |cx: &mut TestAppContext, path: &str| {
        let asked = request(Some(path), false);
        cx.update(|cx| crate::open_request::handle_open(cx, &services, asked, Instant::now()))
    };

    let before = window_ids(cx);
    let window = opened_window(cx, &before, |cx| open(cx, r"C:\dl\w.custom"));
    let view = loaded_view(cx, window, r"C:\dl");
    until(cx, "the file selected, with a note", |cx| {
        cx.update(|cx| {
            let v = view.read(cx);
            selected_names(v) == ["w.custom"] && v.error.is_some()
        })
    });
    assert!(shell.opened.lock().is_empty(), "not handed back to Windows");
    let note = cx.update(|cx| view.read(cx).error.clone().unwrap_or_default());
    assert!(note.contains(&*t!("error.opens_with_arke")), "{note}");

    let before = window_ids(cx);
    let _ = opened_window(cx, &before, |cx| open(cx, r"C:\dl\n.txt"));
    until(cx, "n.txt opened", |_| !shell.opened.lock().is_empty());
    assert_eq!(*shell.opened.lock(), [p(r"C:\dl\n.txt")]);
}

/// #913's hard stop: the same folder asked for again and again within a few seconds (Arke and the
/// shell handing it to each other) opens a window the first few times, then nothing more. Each
/// request is still answered as handled, or the `arke.exe` that sent it would open a window
/// itself. Another folder opens as usual.
#[gpui::test]
fn a_request_that_keeps_coming_back_stops_opening_windows(cx: &mut TestAppContext) {
    use arke_core::takeover::REPEAT_LIMIT;
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    let open = |cx: &mut gpui::App, path: &str| {
        let asked = request(Some(path), false);
        crate::open_request::handle_open(cx, &services, asked, Instant::now())
    };

    // All at once, as a loop sends them: well within the few seconds.
    let answers: Vec<bool> =
        cx.update(|cx| (0..REPEAT_LIMIT + 3).map(|_| open(cx, r"C:\b")).collect());
    assert!(answers.iter().all(|handled| *handled), "{answers:?}");
    cx.run_until_parked();
    assert_eq!(
        workspaces(cx).len(),
        1 + REPEAT_LIMIT,
        "no window past the limit"
    );

    assert!(cx.update(|cx| open(cx, r"C:\c")));
    cx.run_until_parked();
    assert_eq!(
        workspaces(cx).len(),
        2 + REPEAT_LIMIT,
        "another folder opens"
    );
}

/// #1335: "Open folders in Arke" isn't held to #913's limit. A link to a folder clicked many times
/// within a second or two (File Explorer's launcher ended each time, the early path) and the
/// windows of launchers that had handed over already (the watcher) all open in Arke; none is
/// answered `false`, which gave the folder to File Explorer, its window in front of Arke's.
#[gpui::test]
fn a_taken_over_folder_asked_for_again_and_again_always_opens(cx: &mut TestAppContext) {
    use arke_core::takeover::REPEAT_LIMIT;
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);

    // One after another as the takeover sends them, well within #913's few seconds: twice its
    // limit, early and late in turn.
    let asked = 2 * (REPEAT_LIMIT + 1);
    let replies: Vec<flume::Receiver<bool>> = (0..asked)
        .map(|ix| {
            let (reply, answer) = flume::bounded(1);
            let request = crate::platform::takeover::OpenRequest {
                target: arke_core::takeover::Target::Folder(p(r"C:\b")),
                select: vec!["file_000000.txt".to_owned()],
                explorer_thread: 0,
                early: ix % 2 == 0,
                unchecked: false,
                reply,
                explorer_kept: Arc::default(),
            };
            cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, request));
            cx.run_until_parked();
            answer
        })
        .collect();
    let got: Vec<bool> = replies.iter().map(|reply| answer(cx, reply)).collect();
    assert_eq!(got, vec![true; asked], "every one opened in Arke");
    cx.run_until_parked();
    // Each late window went to the tab its launch opened early: one window per launch.
    assert_eq!(workspaces(cx).len(), 1 + asked / 2);
}

/// #1336: Arke busy for longer than the watcher waits. The watcher showed File Explorer's window
/// again and said so (`explorer_kept`): the request that comes through afterwards opens nothing,
/// or the folder would show in Arke and in File Explorer, whose window stays once Arke's closes.
/// The early path never says so: its launcher was ended, so its folder opens however late, even
/// when nobody waits for the answer any more. A window still waited for opens as usual.
#[gpui::test]
fn a_takeover_file_explorer_kept_does_not_open_in_arke_as_well(cx: &mut TestAppContext) {
    let fs = fake_fs();
    let (ws, vcx) = setup_workspace(cx, Arc::clone(&fs), r"C:\a");
    let first = ws.update(vcx, |ws, _| ws.active_view().clone());
    wait_until(vcx, &first, "a", loaded(r"C:\a"));
    let cx = &mut vcx.cx;
    settings(cx, |s| s.single_window = false);
    let services = services(&fs);
    let ask = |cx: &mut TestAppContext, request: crate::platform::takeover::OpenRequest| {
        cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, request));
        settle(cx);
    };

    // The watcher gave up first: it dropped its receiver and marked the request.
    let kept = taken_over(r"C:\b", &["file_000000.txt"], false);
    kept.explorer_kept
        .store(true, std::sync::atomic::Ordering::SeqCst);
    ask(cx, kept);
    assert_eq!(
        workspaces(cx).len(),
        1,
        "File Explorer shows it: nothing here"
    );

    // From the early path, with nobody waiting any more (`taken_over` drops the receiver).
    let before = window_ids(cx);
    let window = opened_window(cx, &before, |cx| {
        ask(cx, taken_over(r"C:\c", &[], true));
        true
    });
    let _ = loaded_view(cx, window, r"C:\c");

    // A window the watcher still waits for.
    let (reply, answered) = flume::bounded(1);
    let waited = crate::platform::takeover::OpenRequest {
        reply,
        ..taken_over(r"C:\d", &[], false)
    };
    let before = window_ids(cx);
    cx.update(|cx| crate::open_request::answer_taken_over(cx, &services, waited));
    assert!(answer(cx, &answered), "opened and answered");
    let window = opened_window(cx, &before, |_| true);
    let _ = loaded_view(cx, window, r"C:\d");
    assert_eq!(workspaces(cx).len(), 3);
}
