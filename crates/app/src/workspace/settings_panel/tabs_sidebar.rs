//! Settings › Tabs and windows › Tabs, and Sidebar and Home: where the tabs go and what opening
//! and closing them does, and how the sidebar behaves. Which of its sections show, and in what
//! order, is arranged in the sidebar itself (`layout.rs`, R-10). The Recycle Bin among the
//! favorites is also changed from the sidebar's own menus (#308); this is a second place for the
//! same setting. Home follows the sidebar: it hides the favorites and the network when the
//! sidebar does (#539, #584).

use std::borrow::Cow;

use gpui::{AnyElement, App, Context, div, prelude::*};
use rust_i18n::t;

use super::rows::{card, choice, needs, set, sub_row, switch};
use super::{Page, SettingsPanel};
use crate::assets::Icon;
use crate::settings::{HomePart, SidebarSection, LastTabAction, NewTabAction, SIDEBAR_PEEK_MAX_MS, TabLayout};
use crate::theme;

/// Side or top.
pub(super) fn tab_layout_options() -> [(TabLayout, Cow<'static, str>); 2] {
    [
        (TabLayout::Vertical, t!("settings.tabs_side")),
        (TabLayout::Horizontal, t!("settings.tabs_top")),
    ]
}

pub(super) fn tab_layout(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::TabsSide,
        t!("settings.tabs"),
        None,
        choice(
            "tabs",
            &tab_layout_options(),
            p.s.tab_layout,
            |st, v| st.tab_layout = v,
            p.ui,
        ),
    )
}

/// Under the Tabs card: a double click on a tab closes it, but for a pinned one (#471). Off at
/// first, so a double click only shows the tab, as before.
pub(super) fn tab_double_click(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sub_row(
        t!("settings.double_click_closes_tab"),
        switch(
            "double-click-closes-tab",
            p.s.double_click_closes_tab,
            |st| {
                st.double_click_closes_tab = !st.double_click_closes_tab;
            },
        ),
    )
}

pub(super) fn one_tab_per_folder(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::TabOpen,
        t!("settings.one_tab_per_folder"),
        None,
        switch("one-tab-per-folder", p.s.one_tab_per_folder, |st| {
            st.one_tab_per_folder = !st.one_tab_per_folder;
        }),
    )
}

/// What Ctrl+T does (#90).
pub(super) fn new_tab_options() -> [(NewTabAction, Cow<'static, str>); 4] {
    [
        (NewTabAction::GoToFolder, t!("settings.new_tab_box")),
        (NewTabAction::ThisPc, t!("sidebar.this_pc")),
        (NewTabAction::Home, t!("settings.new_tab_home")),
        (NewTabAction::CurrentFolder, t!("settings.new_tab_here")),
    ]
}

pub(super) fn new_tab(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let home = !p.s.is_hidden(crate::settings::SidebarSection::Home);
    let options: Vec<_> = new_tab_options()
        .into_iter()
        .filter(|(v, _)| home || *v != NewTabAction::Home)
        .collect();
    let selected = if !home && p.s.new_tab == NewTabAction::Home {
        NewTabAction::ThisPc
    } else {
        p.s.new_tab
    };
    card(
        Icon::TabNew,
        t!("settings.new_tab"),
        None,
        choice("new-tab", &options, selected, |st, v| st.new_tab = v, p.ui),
    )
}

/// What the close buttons and Ctrl+W do in split view.
pub(super) fn split_close_options() -> [(bool, Cow<'static, str>); 2] {
    [(false, t!("settings.close_one_pane")), (true, t!("settings.close_both_panes"))]
}

pub(super) fn split_close(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(Icon::Split, t!("settings.split_close"), None, choice(
        "split-close", &split_close_options(), p.s.close_both_panes, |st, v| st.close_both_panes = v, p.ui,
    ))
}

/// What closing the last tab does (#253, #255).
pub(super) fn last_tab_options() -> [(LastTabAction, Cow<'static, str>); 3] {
    [
        (LastTabAction::CloseWindow, t!("settings.last_tab_close")),
        (LastTabAction::ThisPc, t!("sidebar.this_pc")),
        (LastTabAction::Home, t!("settings.last_tab_home")),
    ]
}

pub(super) fn last_tab(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let home = !p.s.is_hidden(crate::settings::SidebarSection::Home);
    let options: Vec<_> = last_tab_options()
        .into_iter()
        .filter(|(v, _)| home || *v != LastTabAction::Home)
        .collect();
    let selected = if !home && p.s.last_tab == LastTabAction::Home {
        LastTabAction::ThisPc
    } else {
        p.s.last_tab
    };
    card(
        Icon::Close,
        t!("settings.last_tab"),
        None,
        choice(
            "last-tab",
            &options,
            selected,
            |st, v| st.last_tab = v,
            p.ui,
        ),
    )
}

/// Also on the right-click menu of the collapsed sidebar; off by default.
pub(super) fn profile_in_this_pc(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::KfUser,
        t!("settings.profile_in_this_pc"),
        None,
        switch("profile-in-this-pc", !p.s.hide_profile_in_this_pc, |st| {
            st.hide_profile_in_this_pc = !st.hide_profile_in_this_pc;
        }),
    )
}

pub(super) fn sidebar_drive_badges(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Drive,
        t!("settings.sidebar_drive_badges"),
        None,
        switch("sidebar-drive-badges", p.s.sidebar_drive_badges, |st| {
            st.sidebar_drive_badges = !st.sidebar_drive_badges;
        }),
    )
}


pub(super) fn sidebar_peek(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Sidebar,
        t!("settings.sidebar_peek"),
        None,
        switch("sidebar-peek", p.s.sidebar_peek, |st| {
            st.sidebar_peek = !st.sidebar_peek;
        }),
    )
}

pub(super) fn sidebar_expanded(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Sidebar,
        t!("settings.sidebar_expanded"),
        None,
        switch("sidebar-expanded", !p.s.sidebar_collapsed, |st| {
            st.sidebar_collapsed = !st.sidebar_collapsed;
        }),
    )
}

pub(super) fn show_sidebar_toggle(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Sidebar,
        t!("settings.show_sidebar_toggle"),
        None,
        switch("show-sidebar-toggle", !p.s.hide_sidebar_toggle, |st| {
            st.hide_sidebar_toggle = !st.hide_sidebar_toggle;
        }),
    )
}

pub(super) fn sidebar_width_locked(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Sidebar,
        t!("settings.sidebar_width_locked"),
        None,
        switch("sidebar-width-locked", p.s.sidebar_width_locked, |st| {
            st.sidebar_width_locked = !st.sidebar_width_locked;
        }),
    )
}

pub(super) fn sidebar_peek_delay(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    use crate::a11y::A11yExt as _;

    const STEP: u16 = 50;
    let value = p.s.sidebar_peek_delay_ms.min(SIDEBAR_PEEK_MAX_MS);
    let enabled = p.s.sidebar_peek;
    let label = t!("settings.sidebar_peek_delay");
    let save = |value, cx: &mut App| set(cx, |st| st.sidebar_peek_delay_ms = value);
    let track = crate::slider::slider(
        f32::from(value) / f32::from(SIDEBAR_PEEK_MAX_MS),
        std::rc::Rc::clone(&p.panel.sidebar_delay_drag),
        std::rc::Rc::new(move |fraction, _, cx| {
            let steps = SIDEBAR_PEEK_MAX_MS / STEP;
            save((fraction * f32::from(steps)).round() as u16 * STEP, cx);
        }),
    )
    .w(theme::scaled_px(136.));
    let control = div()
        .id("sidebar-peek-delay")
        .a11y(gpui::Role::Slider, label.clone().into_owned())
        .a11y_node(move |node| {
            if !enabled {
                node.set_disabled();
            }
            node.set_numeric_value(f64::from(value));
            node.set_min_numeric_value(0.);
            node.set_max_numeric_value(f64::from(SIDEBAR_PEEK_MAX_MS));
            node.set_numeric_value_step(f64::from(STEP));
        })
        .when(enabled, arke_ui::keynav::KeyStop::key_stop)
        .rounded(theme::r_8())
        .flex()
        .items_center()
        .gap(theme::s_8())
        .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
            if !enabled || event.keystroke.modifiers.modified() {
                return;
            }
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => value.saturating_sub(STEP),
                "right" | "up" => (value + STEP).min(SIDEBAR_PEEK_MAX_MS),
                "pagedown" => value.saturating_sub(STEP * 5),
                "pageup" => (value + STEP * 5).min(SIDEBAR_PEEK_MAX_MS),
                "home" => 0,
                "end" => SIDEBAR_PEEK_MAX_MS,
                _ => return,
            };
            cx.stop_propagation();
            save(next, cx);
        })
        .child(track)
        .child(
            div()
                .w(theme::scaled_px(56.))
                .text_right()
                .child(t!("settings.sidebar_peek_delay_value", ms = value).into_owned()),
        );
    card(
        Icon::Sidebar,
        label,
        None,
        needs(enabled, control.into_any_element()),
    )
}

pub(super) fn sidebar_follow(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Subfolders,
        t!("settings.sidebar_follow"),
        None,
        switch("sidebar-follow", p.s.sidebar_follow, |st| {
            st.sidebar_follow = !st.sidebar_follow;
        }),
    )
}

/// Home itself, on or off: the same as hiding it from the sidebar's menu. Under it on the card, a
/// switch for each part it shows (#1551). The recent files (#710 #1021) are one of them; Windows'
/// own "show recently used files" still turns that list off for every program.
pub(super) fn home_shown(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::KfHome,
        t!("home.title"),
        None,
        switch("home-shown", p.s.home_on(), |st| {
            let on = st.home_on();
            st.set_hidden(SidebarSection::Home, on);
        }),
    )
}

/// One part's switch under [`home_shown`]: dimmed while Home is off, which switching the last part
/// off does too. Switching on a part the sidebar hides shows it there again
/// (`Settings::set_home_shows`).
fn home_part(
    part: HomePart,
    id: &'static str,
    title: Cow<'static, str>,
    p: &Page<'_>,
) -> AnyElement {
    let row = sub_row(
        title,
        switch(id, p.s.home_shows(part), move |st| {
            let shown = st.home_shows(part);
            st.set_home_shows(part, !shown);
        }),
    );
    needs(p.s.home_on(), row)
}

pub(super) fn home_favorites(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(
        HomePart::Favorites,
        "home-favorites",
        t!("sidebar.favorites"),
        p,
    )
}

pub(super) fn home_drives(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(HomePart::Drives, "home-drives", t!("home.drives"), p)
}

pub(super) fn home_network(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(HomePart::Network, "home-network", t!("home.network"), p)
}

/// The id is the one the row had as a card of its own: it is the same stored setting.
pub(super) fn home_recent_files(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(HomePart::Recent, "home-recent-files", t!("home.recent"), p)
}

/// The Recycle Bin at the end of the favorites; its page's pin button and the sidebar's menus
/// change it too (#308).
pub(super) fn recycle_pinned(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Trash,
        t!("settings.recycle_pinned"),
        None,
        switch("recycle-pinned", p.s.recycle_pinned, |st| {
            st.recycle_pinned = !st.recycle_pinned;
        }),
    )
}
