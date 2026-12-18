//! Buttons drawn with the pane's look that other views use too: the ghost icon buttons, the
//! window's caption buttons and the bars' vertical divider.

use rust_i18n::t;

use gpui::{App, ClickEvent, SharedString, Window, WindowControlArea, div, prelude::*, px, svg};

use super::super::toolbar::ToolbarStop as _;
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::chrome::ChromeExt as _;
use crate::theme;
use crate::workspace::TooltipBelowExt as _;

pub(in crate::explorer) fn vertical_divider() -> impl IntoElement {
    div()
        .w(px(1.))
        .h(theme::s_16())
        .mx(theme::s_4())
        .flex_none()
        .bg(theme::line())
}

/// One segment of the view switcher's segmented toggle: a folder's, and the Recycle Bin's
/// (#1042).
pub(crate) fn view_segment(
    id: &'static str,
    icon: Icon,
    active: bool,
    tip: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(crate::theme::scaled_px(28.))
        .h(super::super::viewopts::segment_h())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .map(|d| crate::components::segment(d, active, theme::text_subtle()))
        .toolbar_button(id, on_click)
        .child(
            svg()
                .path(icon.path())
                .size(theme::icon())
                .text_color(if active {
                    theme::text()
                } else {
                    theme::text_subtle()
                }),
        )
        .a11y_lazy(gpui::Role::RadioButton, || tip.to_string())
        .aria_toggled(crate::a11y::toggled(active))
        .tooltip_below(tip.to_string())
}

/// Top bar icon button: no background until hover.
pub(crate) fn ghost_button(
    id: &'static str,
    icon: Icon,
    enabled: bool,
    tip: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    ghost_button_turned(id, icon, 0., enabled, tip, on_click)
}

/// [`ghost_button`] that tells the key doing the same (`keys`, as UI Automation's
/// AcceleratorKey), for a button Quick Look's keys also reach (#795).
pub(crate) fn ghost_button_keyed(
    id: &'static str,
    icon: Icon,
    enabled: bool,
    tip: impl std::fmt::Display,
    keys: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let tip = SharedString::from(tip.to_string());
    crate::components::IconButton::new(id, icon, tip.clone())
        .disabled(!enabled)
        .into_div()
        .aria_keyshortcuts(keys)
        .when(enabled, |d| d.toolbar_button(id, on_click))
        .tooltip_below(tip)
}

/// [`ghost_button`] with its icon rotated by `turn` radians (a chevron pointing up or down).
pub(crate) fn ghost_button_turned(
    id: &'static str,
    icon: Icon,
    turn: f32,
    enabled: bool,
    tip: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    ghost_button_inked(id, icon, turn, None, enabled, tip, on_click)
}

/// [`ghost_button`] with its icon in the accent color while `signal` (the refresh button just
/// after a refresh landed, with animations off: #612).
pub(crate) fn ghost_button_signal(
    id: &'static str,
    icon: Icon,
    signal: bool,
    enabled: bool,
    tip: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let ink = (signal && enabled).then(theme::signal);
    ghost_button_inked(id, icon, 0., ink, enabled, tip, on_click)
}

/// [`ghost_button_turned`], its icon drawn in `ink` instead of the muted text color. The top
/// bar's icon button ([`crate::components::IconButton`] at its full size), with the toolbar's
/// keys and its tooltip below it.
fn ghost_button_inked(
    id: &'static str,
    icon: Icon,
    turn: f32,
    ink: Option<gpui::Rgba>,
    enabled: bool,
    tip: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let tip = SharedString::from(tip.to_string());
    crate::components::IconButton::new(id, icon, tip.clone())
        .disabled(!enabled)
        .turn(turn)
        .when_some(ink, crate::components::IconButton::icon_color)
        .into_div()
        .when(enabled, |d| d.toolbar_button(id, on_click))
        .tooltip_below(tip)
}

/// Both styles share the title row's layout and native hit testing.
/// Clicks are still handled by the system (`WindowControlArea`), so maximize gets the Windows 11
/// snap layouts menu. Maximized, they also take the screen edge above them and Close the corner
/// (`caption.rs`).
pub(crate) fn caption_buttons(window: &Window, cx: &App) -> gpui::Div {
    caption_group(window, cx, theme::h_bar()).pl(theme::s_8())
}

/// [`caption_buttons`] without the space before them (the title row makes that space a drag
/// area).
pub(crate) fn caption_group(window: &Window, cx: &App, row_height: gpui::Pixels) -> gpui::Div {
    let windows_style = crate::caption::native_caption(cx);
    let maximized = window.is_maximized();
    let gap = if windows_style { px(0.) } else { theme::s_2() };
    let button = |id: &'static str, icon: Icon, area: WindowControlArea, close: bool| {
        let hover = match (close, windows_style) {
            (true, true) => gpui::rgb(0xc42b1c),
            (true, false) => theme::danger_wash(true),
            (false, _) => theme::wash_strong(),
        };
        let radius = if windows_style { px(0.) } else { theme::r_8() };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .a11y_button(match area {
                WindowControlArea::Min => t!("window.minimize"),
                WindowControlArea::Max if maximized => t!("window.restore"),
                WindowControlArea::Max => t!("window.maximize"),
                _ => t!("window.close"),
            })
            // The system handles the mouse here; a screen reader's Enter comes this way (#322).
            .a11y_on_click(move |window, _| match area {
                WindowControlArea::Min => window.minimize_window(),
                WindowControlArea::Max if maximized => {
                    if let Some(hwnd) = super::super::Explorer::owner_from(window) {
                        crate::platform::sys::restore_window(hwnd);
                    }
                }
                WindowControlArea::Max => window.zoom_window(),
                _ => window.remove_window(),
            })
            .size(theme::h_ctl())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .when(windows_style, |d| {
                // Extend upwards while keeping the glyph level with the search field.
                let top = ((row_height - theme::h_ctl()) / 2.).max(px(0.));
                d.h(theme::h_ctl() + top).mt(-top).pt(top)
                    .w(crate::caption::windows_button_width())
            })
            .rounded(radius)
            .caption_area(area)
            .hover(move |s| {
                let s = s.bg(hover);
                if close && windows_style { s.text_color(gpui::white()) } else { s }
            })
            .when(windows_style, |d| {
                d.text_color(if window.is_window_active() { theme::text() } else { theme::text_muted() })
            })
            .when(!windows_style, |d| d.child(crate::caption::edge_hit(area, close, gap, hover, radius)))
            .when(windows_style, |d| {
                // Windows' caption glyphs are designed for a 10 px em.
                let glyph = match area {
                    WindowControlArea::Min => "\u{e921}",
                    WindowControlArea::Max if maximized => "\u{e923}",
                    WindowControlArea::Max => "\u{e922}",
                    _ => "\u{e8bb}",
                };
                let em = theme::scaled_px(10.);
                d.child(div().debug_selector(move || format!("{id}-glyph"))
                    .font_family("Segoe MDL2 Assets").text_size(em).line_height(em).child(glyph))
            })
            .when(!windows_style, |d| d.child(
                svg()
                    .path(icon.path())
                    .size(theme::icon())
                    .text_color(if close {
                        theme::text()
                    } else {
                        theme::text_muted()
                    }),
            ))
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(gap)
        // Move the row's trailing inset before the group. All three hit targets
        // then have the same width, with Close ending at the window edge.
        .when(windows_style, |d| d.ml(theme::s_8()).mr(-theme::s_8()))
        .child(button(
            "win-min",
            Icon::WinMin,
            WindowControlArea::Min,
            false,
        ))
        .child(button(
            "win-max",
            if maximized {
                Icon::WinRestore
            } else {
                Icon::WinMax
            },
            WindowControlArea::Max,
            false,
        ))
        .child(button(
            "win-close",
            Icon::WinClose,
            WindowControlArea::Close,
            true,
        ))
}
