//! Home page. Opened from the top of the sidebar and replaces the panes, like the Recycle Bin page.
//! The page itself is in `home.rs`; this handles open/close, the top bar, and yielding on navigation.

use arke_core::NavPage;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Subscription, Window, div, prelude::*, px,
};
use rust_i18n::t;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::Workspace;
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::home::{Favorite, HomeEvent, HomePage, MenuOf};
use crate::page_filter::FilterPage as _;
use crate::settings::SettingsStore;
use crate::theme;

pub(super) struct HomeView {
    pub(super) location: NavPage,
    view: Entity<HomePage>,
    /// Tab that owns the page.
    pub(super) owner: super::pages::Owner,
    _events: Subscription,
}

/// Whether there is a Home (`Settings::home_on`).
pub(crate) fn home_on(cx: &App) -> bool {
    SettingsStore::try_global(cx).is_none_or(|s| s.read(cx).settings.home_on())
}

/// The favorites as the sidebar's tiles show them: same list and order, a name of its own first
/// (#259), otherwise the place's (mapped drives keep their custom name) or the folder's; same icons.
fn sidebar_favorites(
    places: &[crate::shell::Place],
    location: NavPage,
    cx: &mut App,
) -> Vec<Favorite> {
    match location {
        NavPage::Favorites => super::sidebar::all_favorite_folders(places, cx),
        NavPage::Home => super::sidebar::home_favorites(places, cx),
        NavPage::ThisPc | NavPage::Network | NavPage::Wsl | NavPage::RecycleBin => Vec::new(),
    }
}

/// The Home row at the top of the sidebar.
impl super::sidebar::Sidebar {
    /// Sidebar Home button. Shows as selected while open; clicking again closes it. `None` while
    /// Home is hidden (#323): a right click on it offers that. `in_list`: drawn among the places,
    /// where the sections were arranged to put it (R-10), rather than above them.
    pub(super) fn render_home_button(
        &self,
        in_list: bool,
        cx: &App,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        use crate::settings::SidebarSection;
        if super::sidebar::section_hidden(SidebarSection::Home, cx) {
            return None;
        }
        let open = self.props.home_open;
        // Lined up with the first row beside it, under the title row both share (#574): the tab
        // strip with tabs on top in their own row, the pane's row of buttons with tabs in the
        // sidebar or in the title bar. Centered on that row, so its text sits on the same line
        // as the tabs' or the path bar's.
        let beside = if Workspace::strip_own_row(cx) {
            theme::h_bar()
        } else {
            theme::h_ctx()
        };
        let lead = ((beside - theme::h_row_side()) / 2.).max(px(0.));
        let row = div()
            .id("open-home")
            .debug_selector(|| "open-home".to_owned())
            .a11y(gpui::Role::Link, t!("home.title"))
            // Where the layout editor finds Home's section (`layout/marks.rs`).
            .map(|d| {
                use crate::layout::marks::{Mark, mark};
                mark(d, Mark::Item(crate::layout::Item::Home))
            })
            .relative()
            .flex_none()
            .h(theme::h_row_side())
            // Among the places it is one of their rows, inside their padding.
            .when(!in_list, |d| {
                d.mt(lead)
                    // The places and tabs' left edge, so its icon and text line up with theirs
                    // (#686).
                    .ml(self.rail_gutter(theme::s_12()))
                    .mr(self.rail_gutter(theme::s_8()))
                    .mb(theme::s_4())
            })
            .pl(self.row_padding())
            .flex()
            .items_center()
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(open, |d| d.text_color(theme::text()).child(super::sidebar::here_layer()))
            .when(!open, |d| {
                super::sidebar::nav_hover(d.text_color(theme::text_muted()), "open-home")
            })
            .child(crate::assets::tinted(Icon::KfHome, theme::icon(), theme::text()))
            .when(self.label_opacity.get() > 0., |d| d.child(div().flex_1().min_w_0().truncate().opacity(self.label_opacity.get()).child(t!("home.title").into_owned())))
            .on_click(self.on_window(move |this, e: &ClickEvent, window, cx| {
                // Home while it is shown stays: closing it would close the tab that was
                // opened for it (#581), and File Explorer's Home doesn't toggle either.
                if !this.ctrl_clicked_page(super::pages::PageKind::Home, e.modifiers(), window, cx) {
                    this.open_home(false, window, cx);
                }
            }))
            // Middle click opens it in a new tab behind.
            .on_mouse_down(
                gpui::MouseButton::Middle,
                self.on_window(|this, e: &gpui::MouseDownEvent, window, cx| {
                    this.open_page_in_background(super::pages::PageKind::Home, e.modifiers.control, window, cx);
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                self.on_window(|this, e: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let items = super::sidebar::section_menu(SidebarSection::Home, false, cx);
                    this.open_sidebar_menu(e.position, items, cx);
                }),
            );
        Some(row)
    }
}

impl Workspace {
    /// The Home page the active tab shows. Each tab that shows Home has its own page (#530).
    fn home_here(&self) -> Option<&HomeView> {
        self.pages.homes.iter().find(|p| self.shows(&p.owner))
    }

    /// Whether the active tab is showing Home.
    pub(super) fn home_open(&self) -> bool {
        self.home_here().is_some()
    }

    pub(super) fn computer_open(&self) -> bool {
        self.home_here()
            .is_some_and(|p| p.location == NavPage::ThisPc)
    }

    pub(super) fn favorites_open(&self) -> bool {
        self.home_here()
            .is_some_and(|p| p.location == NavPage::Favorites)
    }

    pub(super) fn network_open(&self) -> bool {
        self.home_here()
            .is_some_and(|p| p.location == NavPage::Network)
    }

    pub(super) fn wsl_open(&self) -> bool {
        self.home_here().is_some_and(|p| p.location == NavPage::Wsl)
    }

    pub(super) fn home_disabled(cx: &App) -> bool {
        SettingsStore::try_global(cx).is_some_and(|s| {
            s.read(cx)
                .settings
                .is_hidden(crate::settings::SidebarSection::Home)
        })
    }

    /// Removes the Home page the active tab shows and returns it.
    pub(super) fn take_home_here(&mut self) -> Option<HomeView> {
        let ix = self.pages.homes.iter().position(|p| self.shows(&p.owner))?;
        Some(self.pages.homes.remove(ix))
    }

    /// Whether tab `ix` shows Home (one of its panes owns a Home page).
    pub(super) fn tab_has_home(&self, ix: usize) -> bool {
        self.pages
            .homes
            .iter()
            .any(|p| self.tab_of(&p.owner) == Some(ix))
    }

    /// A new window opened for a folder another program (File Explorer) was asked to show: the
    /// folder is already loading; select what it was asked to select, or show Home / the Recycle Bin.
    pub(crate) fn show_taken_over(
        &mut self,
        target: arke_core::takeover::Target,
        select: Vec<std::sync::Arc<str>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use arke_core::takeover::Target;
        match target {
            // With nothing to select the folder may be in already (`Self::list_in_first_frame`);
            // with something it is still on its way.
            Target::Folder(_) => {
                self.active_view()
                    .update(cx, |explorer, _| explorer.select_on_arrival(select));
            }
            Target::Home => self.open_home_as(false, true, window, cx),
            Target::RecycleBin => self.open_recycle(false, window, cx),
        }
    }

    /// Tab or Shift+Tab inside the Home page: on to its next or previous section. `false` when
    /// the page has none left, so the keyboard goes on to the rest of the window.
    pub(super) fn home_tab_section(&self, forward: bool, cx: &mut Context<Self>) -> bool {
        self.home_here()
            .is_some_and(|p| p.view.update(cx, |home, cx| home.tab_section(forward, cx)))
    }

    /// Tab or Shift+Tab brings the keyboard to the Home page: its first or last section.
    pub(super) fn home_enter(&self, forward: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.home_here() {
            p.view.update(cx, |home, cx| home.enter(forward, cx));
        }
    }

    /// The Home page the active tab shows, as the search box's interface sees it.
    pub(super) fn home_filter_page<'a>(
        &'a self,
        cx: &'a App,
    ) -> Option<&'a dyn crate::page_filter::FilterPage> {
        let page = self.home_here()?;
        Some(page.view.read(cx) as &dyn crate::page_filter::FilterPage)
    }

    /// Something was typed in Home's search box: Home gives way in this tab, even one opened for
    /// it (results show where the search began, as on File Explorer's Home), and the folder under
    /// it searches `scope` with the keyboard in its box to go on typing (#559). Back returns to
    /// Home.
    fn search_from_home(
        &mut self,
        scope: crate::explorer::scope::Scope,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.take_home_here().is_none() {
            return;
        }
        self.focus_active(window, cx);
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.search_from_page(scope, text, window, cx));
        cx.notify();
    }

    pub(super) fn home_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        use gpui::Focusable as _;
        self.home_here().map(|p| p.view.focus_handle(cx))
    }

    /// Switches to the tab that already has it open, otherwise opens it in a new or the current tab.
    pub(super) fn open_home(&mut self, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_home_as(new_tab, new_tab, window, cx);
    }

    /// Up from the root of a drive or WSL distribution: open its overview and focus the card
    /// of the location that was left.
    pub(super) fn open_home_from_drive(
        &mut self,
        drive: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if arke_core::net::share_server(drive).is_some() || arke_core::remote::is_remote(drive) {
            self.open_network(false, window, cx);
        } else if arke_core::net::is_wsl(drive) {
            self.open_wsl(false, window, cx);
        } else {
            self.open_browser_page(true, false, false, window, cx);
        }
        if let Some(page) = self.home_here() {
            page.view.update(cx, |home, cx| home.pick_drive(drive, cx));
        }
    }

    /// Ctrl+T (and the New tab buttons) set to Home: always a new tab with Home, even when Home
    /// is already open somewhere. Every tab has its own Home page, so the others stay as they are.
    pub(super) fn open_home_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_home_fresh(true, true, window, cx);
    }

    /// [`Self::open_home`]; `start`: Home is where the tab starts (a new window or tab, or Home
    /// at startup), so nothing comes before it in the history.
    pub(super) fn open_home_as(
        &mut self,
        new_tab: bool,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = if Self::home_disabled(cx) {
            NavPage::ThisPc
        } else {
            NavPage::Home
        };
        let existing =
            self.home_here()
                .filter(|p| p.location == location)
                .or_else(|| {
                    self.pages.homes.iter().find(|p| {
                        p.location == location && self.tab_of(&p.owner) != Some(self.active)
                    })
                })
                .map(|p| p.owner.clone());
        if self.go_to_page(existing.as_ref(), window, cx) {
            return;
        }
        // A pinned tab keeps its folder: Home gets a tab of its own, as a folder does (#1558).
        let new_tab = new_tab || self.active_keeps_folder(cx);
        self.open_home_fresh(new_tab, start || new_tab, window, cx);
    }

    /// Shows Home in a new tab or the active one, whether or not another tab shows it. While Home
    /// is off, the fork opens This PC instead.
    pub(super) fn open_home_fresh(
        &mut self,
        new_tab: bool,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_page(Self::home_disabled(cx), new_tab, start, window, cx);
    }

    pub(super) fn open_browser_page(
        &mut self,
        computer: bool,
        new_tab: bool,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = if computer {
            NavPage::ThisPc
        } else {
            NavPage::Home
        };
        self.open_browser_location(location, new_tab, start, window, cx);
    }

    pub(super) fn open_favorites(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_location(NavPage::Favorites, new_tab, new_tab, window, cx);
    }

    pub(super) fn open_network(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_location(NavPage::Network, new_tab, new_tab, window, cx);
    }

    pub(super) fn open_wsl(&mut self, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_browser_location(NavPage::Wsl, new_tab, new_tab, window, cx);
    }

    fn open_browser_location(
        &mut self,
        location: NavPage,
        new_tab: bool,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !new_tab
            && !start
            && self
                .home_here()
                .is_some_and(|page| page.location == location)
        {
            return;
        }
        if new_tab {
            self.open_page_tab(window, cx);
        } else {
            self.clear_pages_here();
        }
        self.show_browser_page(location, new_tab, window, cx);
        let view = self.active_view().clone();
        if view.update(cx, |e, _| e.enter_page(location, start)) {
            self.note_navigation(view.entity_id(), cx);
        }
    }

    /// Esc during a drag: a favorite card being dragged on a Home page goes back with the others
    /// to where they were.
    pub(super) fn cancel_home_card_drags(&self, cx: &mut Context<Self>) {
        for home in &self.pages.homes {
            home.view
                .update(cx, super::super::home::HomePage::cancel_card_drag);
        }
    }

    /// Shows the Home page over the active tab (`new_tab`: the tab was opened for it). The
    /// history is the caller's: this only draws the page.
    pub(super) fn show_browser_page(
        &mut self,
        location: NavPage,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::drive_check::check(&self.services.shell, cx);
        let places = Arc::clone(&self.active_view().read(cx).places);
        let shares = SettingsStore::global(cx)
            .read(cx)
            .settings
            .net_places
            .clone();
        let favorites = sidebar_favorites(&places, location, cx);
        let under = crate::spring::Target::Explorer(self.active_view().downgrade());
        let view = cx.new(|cx| {
            let mut page = HomePage::new(
                &self.services,
                location,
                places,
                favorites,
                shares,
                window,
                cx,
            );
            page.set_drop_tab(under);
            page
        });
        let events = cx.subscribe_in(&view, window, Self::on_home_event);
        let owner = self.owner_here(new_tab, cx);
        // One page per tab: a page this tab already has is replaced.
        self.pages.homes.retain(|p| p.owner.view != owner.view);
        self.pages.homes.push(HomeView {
            location,
            view,
            owner,
            _events: events,
        });
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn close_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.take_home_here() {
            self.dismiss_page(&page.owner, window, cx);
        }
    }

    fn on_home_event(
        &mut self,
        home: &Entity<HomePage>,
        event: &HomeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_home_side(home, window, cx);
        // Right click on a card or a recent file: its menu, Home stays.
        match event {
            HomeEvent::AddSsh => return self.add_ssh(None, window, cx),
            HomeEvent::AddNetworkLocation => return self.add_network_location(window, cx),
            HomeEvent::Device(id) => {
                return self.run_sidebar_action(
                    super::sidebar::SidebarAction::DeviceProperties(id.clone()),
                    window,
                    cx,
                );
            }
            HomeEvent::PlaceProperties(path) => {
                return self.run_sidebar_action(
                    super::sidebar::SidebarAction::Properties(path.clone(), true),
                    window,
                    cx,
                );
            }
            HomeEvent::NetworkMenu { device, position } => {
                let items = super::sidebar::network_menu(device.as_deref(), cx);
                if !items.is_empty() {
                    self.open_sidebar_menu(*position, items, cx);
                }
                return;
            }
            HomeEvent::Menu {
                of,
                path,
                position,
                by_key,
            } => {
                use super::sidebar::MenuFor;
                let items = match of {
                    MenuOf::Place => self.tree_menu(path, 0, cx),
                    MenuOf::Favorite => self.folder_menu(path, MenuFor::HomeFavorite, cx),
                    MenuOf::File => {
                        let settings = &SettingsStore::global(cx).read(cx).settings;
                        super::sidebar::file_menu(path, false, settings)
                    }
                };
                self.open_folder_menu(*position, items, *by_key, window, cx);
                return;
            }
            HomeEvent::PartMenu { part, position } => {
                let items = super::sidebar::home_part_menu(*part);
                self.open_sidebar_menu(*position, items, cx);
                return;
            }
            HomeEvent::RenameFavorite(path) => {
                let action = super::sidebar::SidebarAction::RenameFavorite(path.clone());
                self.run_sidebar_action(action, window, cx);
                return;
            }
            // Home's favorites are the sidebar's: reordering them on Home saves the same order.
            HomeEvent::MoveFavorite { path, to } => {
                let slot = SettingsStore::global(cx).read(cx).settings.home_slot(*to);
                self.move_pin(path, slot, cx);
                return;
            }
            HomeEvent::Search { scope, text } => {
                self.search_from_home(*scope, text.clone(), window, cx);
                return;
            }
            HomeEvent::OpenSettings => {
                self.open_settings_for_home(window, cx);
                return;
            }
            _ => {}
        }
        self.run_home_event(event, window, cx);
    }

    /// What a pick on Home does (also from a recent file's menu): opens the folder, here or
    /// elsewhere, or goes to the file.
    pub(super) fn run_home_event(
        &mut self,
        event: &HomeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Middle or Ctrl+click: a new tab, in the background (Home stays) or in front.
        if let HomeEvent::OpenInNewTab { path, activate } = event {
            self.open_child_tab(self.active, path.clone(), *activate, window, cx);
            return;
        }
        if self.home_opens_elsewhere(event, window, cx) {
            return;
        }
        // Keep Network (including the selected computer) until the server actually answers.
        // A failed listing or a cancelled sign-in must not reveal the folder underneath.
        if !self.network_open() || !matches!(event, HomeEvent::OpenFolder(_)) {
            self.take_home_here();
        }
        self.focus_active(window, cx);
        let view = self.active_view().clone();
        match event {
            HomeEvent::OpenFolder(path) => {
                let path = path.clone();
                view.update(cx, |e, cx| e.navigate(path, arke_core::NavKind::New, cx));
            }
            HomeEvent::OpenRecycle => self.open_recycle(false, window, cx),
            HomeEvent::Device(_)
            | HomeEvent::NetworkMenu { .. }
            | HomeEvent::PlaceProperties(_)
            | HomeEvent::AddSsh
            | HomeEvent::AddNetworkLocation
            | HomeEvent::OpenInNewTab { .. }
            | HomeEvent::Menu { .. }
            | HomeEvent::PartMenu { .. }
            | HomeEvent::RenameFavorite(_)
            | HomeEvent::MoveFavorite { .. }
            | HomeEvent::OpenSettings
            | HomeEvent::Search { .. } => {}
            HomeEvent::Reveal(path) => {
                let Some((parent, name)) = arke_core::path::folder_and_name(path) else {
                    return;
                };
                view.update(cx, |e, cx| {
                    e.navigate_selecting(parent, arke_core::NavKind::New, Some(name.into()), cx);
                });
            }
        }
    }

    /// A folder typed or picked in Home's path bar (#479): it opens as a folder picked on Home
    /// does (in this tab, or beside a pinned one). Home already gone: the pane just goes there.
    pub(super) fn path_from_home(
        &mut self,
        source: &Entity<crate::explorer::Explorer>,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.home_open() && self.active_view().entity_id() == source.entity_id() {
            self.run_home_event(&HomeEvent::OpenFolder(path.to_path_buf()), window, cx);
        } else {
            let path = path.to_path_buf();
            source.update(cx, |e, cx| e.navigate(path, arke_core::NavKind::New, cx));
        }
    }

    /// A folder picked on Home that doesn't open under it: in a pinned tab, which keeps Home, it
    /// opens in a new tab; on Home in a tab of its own (Ctrl+T), a tab already showing it comes
    /// forward and the Home tab closes (one tab per folder). Returns whether it was handled.
    fn home_opens_elsewhere(
        &mut self,
        event: &HomeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (folder, select) = match event {
            HomeEvent::OpenFolder(path) => (path.clone(), Vec::new()),
            HomeEvent::Reveal(path) => match arke_core::path::folder_and_name(path) {
                Some((parent, name)) => (parent, vec![std::sync::Arc::from(name)]),
                None => return false,
            },
            HomeEvent::Device(_)
            | HomeEvent::NetworkMenu { .. }
            | HomeEvent::PlaceProperties(_)
            | HomeEvent::AddSsh
            | HomeEvent::AddNetworkLocation
            | HomeEvent::OpenRecycle
            | HomeEvent::OpenInNewTab { .. }
            | HomeEvent::Menu { .. }
            | HomeEvent::PartMenu { .. }
            | HomeEvent::RenameFavorite(_)
            | HomeEvent::MoveFavorite { .. }
            | HomeEvent::OpenSettings
            | HomeEvent::Search { .. } => {
                return false;
            }
        };
        if self.active_pinned_elsewhere(&folder, cx) {
            self.open_child_tab(self.active, folder.clone(), true, window, cx);
        } else {
            let own_tab = self.home_here().is_some_and(|p| p.owner.own_tab());
            let Some(view) = self
                .tab_showing(&folder, cx)
                .filter(|&(tab, _)| own_tab && tab != self.active && Self::one_tab_per_folder(cx))
                .map(|(tab, pane)| self.tabs[tab].panes[pane].view.clone())
            else {
                return false;
            };
            if let Some(page) = self.take_home_here() {
                self.dismiss_page(&page.owner, window, cx);
            }
            if let Some((tab, pane)) = self.locate(&view) {
                self.activate_pane(tab, pane, window, cx);
            }
        }
        if !select.is_empty() {
            self.active_view()
                .update(cx, |e, cx| e.select_in_folder(&folder, select, cx));
        }
        true
    }

    /// Called before paint: closes each Home once its tab is gone or has navigated elsewhere.
    /// Also follows drive changes of the one shown (the others catch up when their tab shows).
    pub(super) fn home_follow_navigation(&mut self, cx: &mut App) {
        let off = Self::home_disabled(cx);
        if off != std::mem::replace(&mut self.pages.home_off, off) && off {
            for pane in self.tabs.iter().flat_map(|t| &t.panes) {
                pane.view.update(cx, |e, _| e.forget_page(NavPage::Home));
            }
            for page in self
                .pages
                .homes
                .iter_mut()
                .filter(|p| p.location == NavPage::Home)
            {
                page.location = NavPage::ThisPc;
                page.view.update(cx, |home, cx| {
                    home.location = NavPage::ThisPc;
                    cx.notify();
                });
                for pane in self
                    .tabs
                    .iter()
                    .flat_map(|t| &t.panes)
                    .filter(|p| p.view.entity_id() == page.owner.view)
                {
                    pane.view.update(cx, |explorer, cx| {
                        explorer.set_page(Some(arke_core::NavPage::ThisPc));
                        cx.notify();
                    });
                }
            }
        }
        if self.pages.homes.is_empty() {
            return;
        }
        let mut pages = std::mem::take(&mut self.pages.homes);
        pages.retain(|p| {
            if p.location == NavPage::Network {
                // display_path already points at the pending request. Only the committed
                // location tells us when to leave, even on reopening the server under the page.
                self.owner_view(&p.owner)
                    .is_some_and(|view| view.read(cx).page() == Some(NavPage::Network))
            } else {
                self.owner_alive(&p.owner, cx)
            }
        });
        self.pages.homes = pages;
        let Some(page) = self.home_here() else {
            return;
        };
        crate::drive_check::check(&self.services.shell, cx);
        let places = Arc::clone(&self.active_view().read(cx).places);
        let rename = self
            .sidebar
            .read(cx)
            .place_rename
            .as_ref()
            .map(|r| (r.path.clone(), r.input.clone()));
        let favorites = sidebar_favorites(&places, page.location, cx);
        // This runs on every frame Home is shown: the settings are lent, not copied.
        page.view.update(cx, |home, cx| {
            let settings = &SettingsStore::global(cx).read(cx).settings;
            home.set_locations(places, &settings.net_places);
            home.set_favorites(favorites);
            home.set_names(&settings.place_names, rename);
            if home.preview_open != settings.preview_pane
                || (home.location == NavPage::ThisPc
                    && home.computer_view != settings.computer_view)
            {
                home.preview_open = settings.preview_pane;
                home.computer_view = settings.computer_view;
                cx.notify();
            }
        });
    }

    /// Gives the Home page shown the custom icons of the favorites that have one (#274), at the
    /// size its cards draw them, asked of the media cache each frame it is drawn (so it keeps
    /// them) as the sidebar's tiles ask for theirs. None while the favorites are hidden.
    pub(super) fn home_sync_favorite_images(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(page) = self.home_here() else {
            return;
        };
        crate::drive_check::check(&self.services.shell, cx);
        let places = Arc::clone(&self.active_view().read(cx).places);
        let favorites = sidebar_favorites(&places, page.location, cx);
        let images = self.home_favorite_images(&favorites, window.scale_factor(), cx);
        page.view
            .update(cx, |home, cx| home.set_favorite_images(images, cx));
    }

    fn home_favorite_images(
        &self,
        favorites: &[Favorite],
        scale: f32,
        cx: &mut Context<Self>,
    ) -> HashMap<PathBuf, Arc<gpui::RenderImage>> {
        use crate::media::MediaKey;
        if favorites.is_empty()
            || (!self.favorites_open()
                && super::sidebar::section_hidden(crate::settings::SidebarSection::Favorites, cx))
        {
            return HashMap::new();
        }
        let media = self.active_view().read(cx).media.clone();
        let px = crate::media::icon_source_px(f32::from(crate::home::card_icon()), scale);
        let keys: Vec<(PathBuf, MediaKey)> = media.update(cx, |m, _| {
            favorites
                .iter()
                // Drive roots have no desktop.ini of their own to show.
                .filter(|(path, ..)| path.parent().is_some() && m.media_allowed(path))
                .map(|(path, ..)| (path.clone(), MediaKey::favorite_icon(path.clone(), px)))
                .collect()
        });
        let workspace = cx.entity_id();
        let wanted: Vec<MediaKey> = keys.iter().map(|(_, key)| key.clone()).collect();
        media.update(cx, |m, cx| m.want(workspace, wanted, cx));
        let store = media.read(cx);
        keys.into_iter()
            .filter_map(|(path, key)| Some((path, store.get(&key)?)))
            .collect()
    }

    /// "Remove from recent files" (#696): the row goes at once, the shortcut after it.
    pub(in crate::workspace) fn remove_recent_on_home(
        &self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.home_here() {
            page.view
                .update(cx, |home, cx| home.remove_recent(path, cx));
        }
    }

    /// Reloads on window activation; recent files may have changed.
    pub(super) fn home_refresh(&self, cx: &mut App) {
        for page in &self.pages.homes {
            page.view.update(cx, HomePage::reload);
        }
    }

    /// Home's favorite card `path` during a drag: whether it is the one lifted, and where it
    /// slides in from (`None` while closed).
    #[cfg(test)]
    pub(crate) fn home_card_drag_for_test(
        &self,
        path: &std::path::Path,
        cx: &App,
    ) -> Option<(bool, Option<(f32, f32)>)> {
        Some(self.home_here()?.view.read(cx).card_drag_for_test(path))
    }

    /// Home page for the content area, or `None` when closed. In a split tab Home takes only the
    /// side it was opened in, which the panes draw (`render_home_side`, #1031).
    pub(super) fn render_home_page(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.tabs[self.active].is_split() {
            return None;
        }
        let page = self.home_here()?;
        let view = self.active_view().clone();
        // Tabs in the title bar: no title row of the page's own (the window's has the tabs); the
        // search box ends the path row, after the path box, as in File Explorer.
        let in_title = Self::tabs_in_title(cx);
        let search = page.view.read(cx).search_box();
        let focus = self.home_focus(cx)?;
        let in_row = search
            .clone()
            .filter(|_| in_title)
            .map(IntoElement::into_any_element);
        let path_row = view.update(cx, |e, cx| {
            e.render_home_path_row(focus, in_row, page.location == NavPage::ThisPc, window, cx)
        });
        // The pane's notices, which Home covers: one about a drive ejected from its card, a
        // favorite taken off, or anything else done from here shows on Home too.
        let toasts = view.update(cx, |e, cx| e.render_toast_stack(cx));
        let top_bar = (!in_title).then(|| {
            let middle = Self::page_title_middle(
                (
                    super::sidebar::location_name(&arke_core::Location::Page(page.location)),
                    self.page_icon(page.owner.view).unwrap_or(Icon::KfHome),
                ),
                search.map(IntoElement::into_any_element),
                ["home-drag", "home-drag-end"],
                &cx.entity().downgrade(),
                &self.title_layout,
                window,
                cx,
            );
            div()
                .h(theme::h_bar())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                .pr(theme::s_8())
                .children(Self::page_lead(cx))
                .children(Self::header_sidebar_controls(
                    true,
                    cx.entity().downgrade(),
                    cx,
                ))
                .children(middle)
                .children(Self::page_caption(window, cx))
        });
        Some(
            div()
                .id("home-page")
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .children(top_bar)
                .children(self.tab_strip_under_bar(window, cx))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .mr(theme::paper_gap())
                        .mb(theme::paper_gap())
                        .rounded(theme::r_paper())
                        .bg(theme::paper())
                        .shadow(theme::workspace_paper_shadow())
                        .overflow_hidden()
                        .child(path_row)
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(page.view.clone())
                                .when(page.location == NavPage::ThisPc, |d| {
                                    d.debug_selector(|| "pc-drive-surface".to_owned()).child(
                                        view.update(cx, |_, cx| {
                                            crate::explorer::Explorer::render_zoom_capture(cx)
                                        }),
                                    )
                                }),
                        )
                        .children(toasts),
                )
                .into_any_element(),
        )
    }

    /// The side `pane` of the active split tab when it shows Home: Home's paper in its place
    /// (#1031). A press there makes it the active side, as a press in a folder does.
    pub(super) fn render_home_side(
        &self,
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.active;
        let view = self.tabs[tab].panes.get(pane)?.view.clone();
        let home = self.home_of(view.entity_id())?;
        let paper = Self::home_paper(home, &view, window, cx);
        let activate = cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
            if this.active == tab && this.tabs.get(tab).is_some_and(|t| t.active_pane != pane) {
                this.activate_pane(tab, pane, window, cx);
            }
        });
        Some(
            div()
                // Each side's own: with Home in both, their elements would share IDs, and a
                // screen reader would get only one of them.
                .id(("home-side", pane))
                .size_full()
                .flex()
                .flex_col()
                .capture_any_mouse_down(activate)
                .child(paper)
                .into_any_element(),
        )
    }

    /// What `home` asks acts on the side of the split tab it shows in (#1031), which becomes the
    /// active one: a screen reader's click comes without the press that would have made it so.
    fn activate_home_side(
        &mut self,
        home: &Entity<HomePage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self
            .pages
            .homes
            .iter()
            .find(|p| p.view == *home)
            .map(|p| p.owner.view)
        else {
            return;
        };
        let tab = &self.tabs[self.active];
        let pane = tab.panes.iter().position(|p| p.view.entity_id() == owner);
        if let Some(pane) = pane.filter(|&p| p != tab.active_pane) {
            self.activate_pane(self.active, pane, window, cx);
        }
    }

    /// The Home page the pane `view` shows, in any tab.
    pub(super) fn home_of(&self, view: gpui::EntityId) -> Option<&HomeView> {
        self.pages.homes.iter().find(|p| p.owner.view == view)
    }

    /// Home's own title row while the active side shows it and the tabs aren't in the title bar
    /// (which has them then): Home's name, its search box where a folder's is (#559), and the
    /// window's buttons.
    pub(super) fn home_title_row(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if Self::tabs_in_title(cx) {
            return None;
        }
        let search = self.home_here()?.view.read(cx).search_box();
        let middle = Self::page_title_middle(
            (
                super::sidebar::location_name(&arke_core::Location::Page(
                    self.home_here()?.location,
                )),
                self.page_icon(self.home_here()?.owner.view)
                    .unwrap_or(Icon::KfHome),
            ),
            search.map(IntoElement::into_any_element),
            ["home-drag", "home-drag-end"],
            &cx.entity().downgrade(),
            &self.title_layout,
            window,
            cx,
        );
        Some(
            div()
                .h(theme::h_bar())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                .pr(theme::s_8())
                .children(Self::page_lead(cx))
                .children(middle)
                .children(Self::page_caption(window, cx))
                .into_any_element(),
        )
    }

    /// Home's paper over the pane `view`: the pane's path row, the page, and the pane's notices.
    fn home_paper(
        page: &HomeView,
        view: &Entity<crate::explorer::Explorer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use gpui::Focusable as _;
        // Tabs in the title bar: no title row of the page's own (the window's has the tabs); the
        // search box ends the path row, after the path box, as in File Explorer.
        let in_title = Self::tabs_in_title(cx);
        let in_row = page
            .view
            .read(cx)
            .search_box()
            .filter(|_| in_title)
            .map(IntoElement::into_any_element);
        // The path bar, where a folder's is (#479): the pane under Home draws it, and gives the
        // keyboard back to the page when done.
        let focus = page.view.focus_handle(cx);
        let path_row = view.update(cx, |e, cx| {
            e.render_home_path_row(focus, in_row, page.location == NavPage::ThisPc, window, cx)
        });
        // The pane's notices, which Home covers: one about a drive ejected from its card, a
        // favorite taken off, or anything else done from here shows on Home too.
        let toasts = view.update(cx, |e, cx| e.render_toast_stack(cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .mr(theme::paper_gap())
            .mb(theme::paper_gap())
            .rounded(theme::r_paper())
            .bg(theme::paper())
            .shadow(theme::elev_2())
            .overflow_hidden()
            .child(path_row)
            .child(div().flex().flex_1().min_h_0().child(page.view.clone()))
            .children(toasts)
    }
}
