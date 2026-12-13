//! The sidebar's sections: each one's heading, which collapses the section and hides it,
//! the rows dropping in under a heading just expanded, and the menu of the sidebar's empty
//! space that brings hidden sections back (#323).

use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, App, ClickEvent, Context, Div, MouseButton, MouseDownEvent,
    SharedString, Stateful, div, prelude::*, px, svg,
};
use rust_i18n::t;

use super::{Sidebar, SidebarAction, SidebarEvent, SidebarRow, row};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::layout::Item;
use crate::layout::marks::Mark;
use crate::settings::{SettingsStore, SidebarSection};
use crate::theme;
use crate::workspace::Workspace;
use crate::workspace::arrange;
use crate::workspace::sidebar_keys::NavRow;

impl Sidebar {
    pub(in crate::workspace) fn row_padding(&self) -> gpui::Pixels {
        row_padding(self.label_opacity.get())
    }

    pub(in crate::workspace) fn rail_gutter(&self, expanded: gpui::Pixels) -> gpui::Pixels {
        let compact = (theme::rail_w() - theme::h_row_side()) / 2.;
        compact + (expanded - compact) * self.label_opacity.get()
    }

    pub(in crate::workspace) fn compact(&self) -> bool {
        theme::sidebar_collapsed() && !self.peek.is_open()
    }

    /// The rows of `section` from `start` on: just expanded by its heading, they drop in under it
    /// like a folder's in the tree.
    pub(in crate::workspace) fn drop_in(
        &self,
        section: SidebarSection,
        items: &mut Vec<AnyElement>,
        start: usize,
    ) {
        let (cued, cue) = &self.section_cue;
        if *cued != Some(section) {
            return;
        }
        let Some(t) = self.cue_progress(cue) else {
            return;
        };
        let rows: Vec<AnyElement> = items.drain(start..).collect();
        items.extend(crate::motion::drop_in(rows, t));
    }

    /// A section's heading opens its page where there is one. The chevron folds the section.
    /// It shows on hover, and
    /// always while collapsed so the section doesn't seem to be gone. `buttons` sit before the
    /// chevron and keep their clicks to themselves. Callers add the drops the heading takes.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps the header layout, click targets and focus order together"
    )]
    pub(super) fn section_header(
        &self,
        section: SidebarSection,
        collapsed: bool,
        buttons: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use super::super::pages::PageKind;

        let (id, title) = section_id(section);
        let page = match section {
            SidebarSection::Favorites => Some(PageKind::Favorites),
            SidebarSection::ThisPc => Some(PageKind::ThisPc),
            SidebarSection::Network => Some(PageKind::Network),
            SidebarSection::Wsl => Some(PageKind::Wsl),
            _ => None,
        };
        let selected = match section {
            SidebarSection::Favorites => self.props.favorites_open,
            SidebarSection::ThisPc => self.props.computer_open,
            SidebarSection::Network => self.props.network_open,
            SidebarSection::Wsl => self.props.wsl_open,
            _ => false,
        };
        let compact = self.compact();
        let (cued, cue) = &self.section_cue;
        let turning = (*cued == Some(section) && cue.live_at(std::time::Instant::now()))
            .then(|| cue.serial());
        let turn = move |t: f32| {
            gpui::Transformation::rotate(gpui::percentage(if collapsed {
                0.25 * (1. - t)
            } else {
                0.25 * t
            }))
        };
        let glyph = svg()
            .path(Icon::ChevronRight.path())
            .size(theme::icon_sm())
            .text_color(theme::text_subtle());
        let glyph = match turning {
            Some(serial) => glyph
                .with_animation(
                    gpui::ElementId::Name(format!("{id}-chev-{serial}").into()),
                    crate::motion::fast(),
                    move |s, t| s.with_transformation(turn(t)),
                )
                .into_any_element(),
            None => glyph.with_transformation(turn(1.)).into_any_element(),
        };
        let header = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .a11y_button(title.clone())
            .when(page.is_some(), |d| d.aria_selected(selected))
            .a11y_open_close(!collapsed, cx.entity().downgrade(), move |this, _, cx| {
                this.toggle_section(section, cx);
            })
            .group(id)
            // Where the layout editor finds the section (`layout/marks.rs`).
            .map(|d| crate::layout::marks::mark(d, Mark::Item(Item::of_section(section))))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(selected, |d| self.place_highlight(d))
            .when(!selected, |d| super::nav_hover(d, id))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(section_label(id, section_icon(section), title, self.label_opacity.get())),
            )
            .when(!buttons.is_empty() && self.label_opacity.get() > 0.5, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        // A click on a button doesn't collapse the section too.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(buttons),
                )
            })
            .when(!compact, |d| d.child(
                div()
                    .id((id, 0usize))
                    .debug_selector(move || format!("{id}-fold"))
                    .mr(self.row_padding())
                    .size(theme::s_20())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(theme::r_4())
                    .when(!collapsed, |d| d.opacity(0.).group_hover(id, |s| s.opacity(1.)))
                    .hover(|s| s.bg(theme::wash_strong()))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        s.toggle_section(section, cx);
                    }))
                    .child(glyph),
            ))
            .when_some(page, |d, page| d.on_mouse_down(MouseButton::Middle,
                self.on_window(move |ws, e: &MouseDownEvent, window, cx| {
                    ws.open_page_in_background(page, e.modifiers.control, window, cx);
                })))
            .on_click(self.on_window(move |ws, e: &ClickEvent, window, cx| {
                if let Some(page) = page {
                    if !ws.ctrl_clicked_page(page, e.modifiers(), window, cx) {
                        ws.open_sidebar_section(section, window, cx);
                    }
                } else if !compact {
                    ws.toggle_section(section, cx);
                }
            }))
            // Hide it, move it among the sections, or bring back a hidden one (#323, #387,
            // #465), as a right click elsewhere on the sidebar does.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    // Taken here, as opening the menu took it: the press is this heading's.
                    cx.stop_propagation();
                    let items = section_menu(section, compact, cx);
                    cx.emit(SidebarEvent::OpenMenu {
                        position: e.position,
                        items,
                    });
                }),
            );
        self.nav_row(
            header,
            SharedString::from(format!("section-{id}")),
            false,
            move || heading_row(section, collapsed, compact),
            self.workspace.clone(),
        )
    }

    /// Collapses a section or expands it again (remembered). This PC expanded again catches up
    /// with the current folder.
    pub(super) fn toggle_section(&mut self, section: SidebarSection, cx: &mut Context<Self>) {
        self.section_cue.0 = Some(section);
        self.section_cue.1.fire();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.toggle_collapsed(section), cx);
        });
        if section == SidebarSection::Network
            && !SettingsStore::global(cx)
                .read(cx)
                .settings
                .is_collapsed(section)
        {
            crate::home::discover_if_stale(cx);
        }
        cx.notify();
    }
}

/// Section heading: its icon, then its title, a row as tall as the sidebar's rows in every
/// density. `id` names the icon's debug selector (`{id}-icon`).
fn row_padding(progress: f32) -> gpui::Pixels {
    let compact = (theme::h_row_side() - theme::icon()) / 2.;
    compact + (theme::s_8() - compact) * progress
}

pub(super) fn section_label(
    id: &'static str,
    icon: Icon,
    text: impl Into<SharedString>,
    progress: f32,
) -> impl IntoElement {
    let text: SharedString = text.into();
    div()
        .min_w_0()
        .overflow_hidden()
        .h(theme::h_row_side())
        .flex()
        .items_center()
        .gap(theme::s_8())
        .px(row_padding(progress))
        // Section heading (like Files): item size, semibold and full ink, so the groups read as
        // headings rather than captions; the weight alone sets them apart from the items. The
        // icon is plain and muted, so it marks the group without competing with the colored
        // place icons of the rows.
        .text_size(theme::fs_14())
        .font_weight(theme::FW_STRONG)
        .text_color(theme::text())
        .child(
            svg()
                .debug_selector(move || format!("{id}-icon"))
                .path(icon.path())
                .flex_none()
                .size(theme::icon())
                .text_color(theme::text_muted()),
        )
        .when(progress > 0., |d| d.child(div().min_w_0().truncate().opacity(progress).child(text)))
}

/// The hairline that sets a section apart from what is above it. Not part of the heading, so
/// it takes no clicks and the keyboard cursor's outline stays on the heading's row.
pub(super) fn section_rule(id: &'static str) -> AnyElement {
    div()
        .debug_selector(move || format!("{id}-rule"))
        .flex_none()
        .h(theme::side_rule_h())
        .px(theme::s_8())
        .flex()
        .items_center()
        .child(div().w_full().h(px(1.)).bg(theme::line()))
        .into_any_element()
}

/// A section heading's element id (also its debug selector and hover group) and title.
pub(super) fn section_id(section: SidebarSection) -> (&'static str, SharedString) {
    let (id, title) = match section {
        // Home has its row, not a heading.
        SidebarSection::Home => ("open-home", t!("home.title")),
        // Kept from when the heading only labelled the pinned list.
        SidebarSection::Favorites => ("pin-list-label", t!("sidebar.favorites")),
        SidebarSection::ThisPc => ("this-pc-header", t!("sidebar.this_pc")),
        SidebarSection::Network => ("network-header", t!("sidebar.network")),
        SidebarSection::Wsl => ("wsl-header", t!("sidebar.wsl")),
        // The Shelf's row, not a heading; the name is what the menu of the empty space lists.
        SidebarSection::Shelf => ("shelf-row", t!("shelf.title")),
        // The Recycle Bin's row, not a heading, as for the Shelf.
        SidebarSection::RecycleBin => ("open-recycle", t!("recycle.title")),
    };
    (id, title.into_owned().into())
}

/// The icon before a section's title: a pin for what was pinned, a drive for This PC, a globe
/// for the network.
const fn section_icon(section: SidebarSection) -> Icon {
    match section {
        SidebarSection::Home => Icon::KfHome,
        SidebarSection::Favorites => Icon::Pin,
        SidebarSection::ThisPc => Icon::Drive,
        SidebarSection::Network => Icon::Globe,
        SidebarSection::Wsl => Icon::Terminal,
        SidebarSection::Shelf => Icon::Shelf,
        SidebarSection::RecycleBin => Icon::Trash,
    }
}

/// What a heading does for the keyboard: Enter opens its page or toggles the group,
/// Shift+F10 opens its menu and Shift+Alt with Up or Down moves its section (R-2).
fn heading_row(section: SidebarSection, collapsed: bool, compact: bool) -> NavRow {
    NavRow {
        depth: 0,
        expanded: Some(!collapsed),
        open: Rc::new(move |ws, window, cx| ws.open_sidebar_section(section, window, cx)),
        expand: Some(Rc::new(move |this, want, cx| {
            if want == collapsed {
                this.toggle_section(section, cx);
            }
        })),
        menu: Some(Rc::new(move |_, cx| section_menu(section, compact, cx))),
        pin: None,
        section: Some(Item::of_section(section)),
    }
}

/// Section-specific actions for a heading, Home or the Shelf.
pub(in crate::workspace) fn section_menu(
    section: SidebarSection,
    compact: bool,
    cx: &App,
) -> Vec<SidebarRow> {
    let mut items = item_menu(Item::of_section(section), cx);
    if compact
        && matches!(
            section,
            SidebarSection::Favorites
                | SidebarSection::Network
                | SidebarSection::ThisPc
                | SidebarSection::Wsl
        )
    {
        let collapsed = SettingsStore::try_global(cx)
            .is_some_and(|s| s.read(cx).settings.is_collapsed(section));
        items.insert(0, fold_row(section, collapsed));
    }
    if section == SidebarSection::ThisPc {
        use SidebarAction as A;
        let commands = [
            row(t!("pc.manage"), A::ComputerManage),
            row(t!("menu.open_in_new_tab"), A::ComputerNewTab),
            row(t!("menu.open_new_window"), A::ComputerNewWindow),
            row(t!("sidebar.add_location"), A::MapDrive),
            row(t!("sidebar.map_drive"), A::ComputerMap),
            row(t!("sidebar.disconnect_drive"), A::ComputerDisconnect),
            row(t!("menu.properties"), A::ComputerProperties),
        ];
        items.splice(0..0, commands);
    }
    if section == SidebarSection::Network {
        items.insert(0, row(t!("sidebar.add_location"), SidebarAction::MapDrive));
    }
    items
}

pub(in crate::workspace) fn fold_row(section: SidebarSection, collapsed: bool) -> SidebarRow {
    let label = if collapsed {
        t!("sidebar.expand_section")
    } else {
        t!("sidebar.collapse_section")
    };
    row(label, SidebarAction::ToggleSection(section))
}

/// [`section_menu`] for any of the sidebar's sections, the tabs too.
pub(in crate::workspace) fn item_menu(item: Item, cx: &App) -> Vec<SidebarRow> {
    let mut items = Vec::new();
    // The Favorites heading offers the compact list that was there all along but hard to find
    // (#924, #829, #522): every favorite a row, checked while they are.
    if item == Item::Favorites
        && let Some(store) = SettingsStore::try_global(cx)
    {
        let settings = &store.read(cx).settings;
        items.push(row(
            t!("sidebar.show_all_as_list"),
            SidebarAction::FavoritesAsList(settings.favorites_in_list()),
        ));
        // Desktop, Downloads and the others, taken off by mistake or long ago, come back from
        // here, where Windows has them (#1081).
        if !crate::quick_access::default_folders_missing(settings, cx).is_empty() {
            items.push(row(
                t!("sidebar.add_back_defaults"),
                SidebarAction::Layout(super::super::arrange::LayoutAction::DefaultFolders),
            ));
        }
    }
    items.extend(arrange::item_rows(item, &[]));
    items.extend(Workspace::sidebar_navigation_rows(cx));
    items
}

/// Whether a section of the sidebar is hidden (#323).
pub(in crate::workspace) fn section_hidden(section: SidebarSection, cx: &App) -> bool {
    SettingsStore::try_global(cx).is_some_and(|s| s.read(cx).settings.is_hidden(section))
}

impl Workspace {
    fn open_sidebar_section(
        &mut self,
        section: SidebarSection,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        match section {
            SidebarSection::Favorites => self.open_favorites(false, window, cx),
            SidebarSection::ThisPc => self.open_browser_page(true, false, false, window, cx),
            SidebarSection::Network => self.open_network(false, window, cx),
            SidebarSection::Wsl => self.open_wsl(false, window, cx),
            _ => self.toggle_section(section, cx),
        }
    }

    /// The menu of the sidebar's empty space (#323): "Show hidden items ›" while a section is
    /// hidden and "Reset sidebar sections" while they aren't as built (R-12), then "Expand to open
    /// folder" (#416). The Recycle Bin, a section of its own since 0.13 (#1026), comes back from
    /// "Show hidden items" like the others (#308).
    pub(super) fn sidebar_space_menu(cx: &App) -> Vec<SidebarRow> {
        let mut items = arrange::area_rows(crate::layout::Area::Sidebar, cx);
        items.extend(Self::sidebar_navigation_rows(cx));
        items
    }

    fn sidebar_navigation_rows(cx: &App) -> Vec<SidebarRow> {
        let mut items = Vec::new();
        let follow =
            SettingsStore::try_global(cx).is_some_and(|s| s.read(cx).settings.sidebar_follow);
        items.push(row(
            t!("sidebar.follow_folder"),
            SidebarAction::ToggleFollow(follow),
        ));
        items
    }

    /// Collapses a section or expands it again. This PC expanded again catches up with the
    /// current folder.
    pub(in crate::workspace) fn toggle_section(
        &mut self,
        section: SidebarSection,
        cx: &mut Context<Self>,
    ) {
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.toggle_section(section, cx));
        cx.notify();
    }
}
