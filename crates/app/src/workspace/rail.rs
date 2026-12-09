//! The collapsed sidebar (#91, #122): a narrow column of icons, toggled with Ctrl+B or the button at
//! its top. Home, the quick access folders, the pinned folders, the Recycle Bin and the Shelf, the
//! drives (as their letters), the vertical tabs and Settings stay one click away, with their names
//! on hover.
//!
//! Resting the pointer on the column opens the full sidebar over the content until the pointer
//! leaves it, like a browser's collapsed vertical tabs (right click the column to turn that off).
//! Clicking the Shelf opens it the same way, since its items need the full width.

use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, DispatchPhase, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, Window, canvas, div, prelude::*, svg,
};
use rust_i18n::t;

use super::sidebar::{Sidebar, SidebarAction};
use super::{ToggleSidebar, TooltipBelowExt as _, Workspace};
use crate::layout::marks::{self, Mark};

/// The full sidebar opened over the collapsed one: whether it is open, the hover changes that
/// open and close it after a rest, and the copy fading out once it closed. Only this module reads
/// or changes it; the rest of the window asks [`Peek::is_open`].
#[derive(Default)]
pub(super) struct Peek {
    /// The collapsed sidebar is open over the content (pointer resting on it, or the Shelf
    /// clicked in it).
    open: bool,
    /// Bumped by every hover change, so a pending open or close that is no longer wanted drops.
    hover: u64,
    /// A close is pending (the pointer left the open sidebar).
    closing: bool,
    /// Opened for a favorite's rename box from the keyboard (Home's menu): the pointer doesn't
    /// close it, the rename's end does (#795).
    held: bool,
}

impl Peek {
    /// The full sidebar is open over the collapsed one.
    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    /// A hover change: a pending open or close from before it drops. Returns the change's
    /// ticket, which a pending open or close checks with [`Self::is_current`].
    const fn bump(&mut self) -> u64 {
        self.closing = false;
        self.hover += 1;
        self.hover
    }

    /// No hover change came after the one that gave `ticket`.
    const fn is_current(&self, ticket: u64) -> bool {
        self.hover == ticket
    }
}

use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::explorer::Explorer;
use crate::settings::SettingsStore;
use crate::theme;

/// How long the pointer must rest, still, on the column before the full sidebar opens over the
/// content. Moving restarts it and a click cancels it: someone heading for a drive or a tab gets
/// there and clicks without the sidebar opening under the pointer.
const PEEK_OPEN: Duration = Duration::from_millis(500);
/// How long the pointer can be outside the open sidebar before it closes (a slip past its edge
/// doesn't close it).
const PEEK_CLOSE: Duration = Duration::from_millis(200);

fn icon(icon: Icon, selected: bool) -> AnyElement {
    svg()
        .path(icon.path())
        .size(theme::icon())
        .flex_none()
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_muted()
        })
        .into_any_element()
}

impl Workspace {
    /// Ctrl+B or the sidebar button: the setting is kept, so the next window starts the same way.
    pub(super) fn toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.update(cx, |s, cx| {
            s.peek.bump();
            s.peek.held = false;
            s.peek.open = false;
            cx.notify();
        });
        let collapsing = !theme::sidebar_collapsed();
        // The keyboard in the sidebar would go with it: it moves to the folder (#795).
        let had_keys = collapsing && self.sidebar.read(cx).focus.contains_focused(window, cx);
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.sidebar_collapsed = collapsing, cx);
        });
        cx.notify();
        if had_keys {
            self.focus_active(window, cx);
        }
    }

    /// Opens the full sidebar over the collapsed one for a favorite's rename box, which is drawn
    /// there: Rename in Home's menu works with the sidebar collapsed too (#795). It stays open
    /// until [`Self::end_rename_peek`].
    pub(super) fn rename_peek(&mut self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |s, cx| {
            cx.notify();
            s.peek.bump();
            s.peek.open = true;
            s.peek.held = true;
        });
        cx.notify();
    }

    /// The rename ended: the full sidebar opened for it goes back into the column.
    pub(super) fn end_rename_peek(&mut self, cx: &mut Context<Self>) {
        let held = self
            .sidebar
            .update(cx, |s, _| std::mem::take(&mut s.peek.held));
        if held && self.sidebar.read(cx).peek.open {
            self.sidebar.update(cx, |s, cx| {
                cx.notify();
                s.peek.bump();
                s.peek.open = false;
            });

            cx.notify();
        }
    }

    /// Keep the rail one icon wide. Its controls occupy real space in the adjacent title row,
    /// except when the user has put the same pair in the visible pane toolbar.
    pub(super) fn compact_header_controls(
        pane_nav: bool,
        ws: gpui::WeakEntity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        if !theme::sidebar_collapsed() {
            return None;
        }
        let pen = crate::layout::Item::EditLayout;
        let store = SettingsStore::try_global(cx)?;
        let settings = &store.read(cx).settings;
        let show_pen = !crate::layout::is_hidden(pen, settings);
        if pane_nav
            && show_pen
            && !marks::on()
            && crate::layout::nav_item_place(pen, settings) == crate::settings::NavPlace::PaneBar
        {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(theme::s_4())
                .px(theme::s_4())
                .child(Self::sidebar_toggle())
                .when(show_pen, |d| {
                    d.child(
                        marks::mark(div(), Mark::Item(pen))
                            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                                let _ = ws.update(cx, |ws, cx| {
                                    let items = super::arrange::nav_item_menu(pen, cx);
                                    ws.open_sidebar_menu(e.position, items, cx);
                                });
                            })
                            .child(crate::explorer::edit_layout_button()),
                    )
                })
                .into_any_element(),
        )
    }

    /// The button that collapses or expands the sidebar of window `ws`.
    pub(crate) fn sidebar_toggle() -> gpui::Stateful<gpui::Div> {
        let label = if theme::sidebar_collapsed() {
            t!("sidebar.expand")
        } else {
            t!("sidebar.collapse")
        }
        .into_owned();
        div()
            .id("sidebar-toggle")
            .debug_selector(|| "sidebar-toggle".to_owned())
            .a11y_button(label.clone())
            .aria_keyshortcuts("Ctrl+B")
            .size(theme::h_ctl())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(theme::r_8())
            .cursor_pointer()
            .hover(|s| s.bg(theme::wash_strong()))
            .child(icon(Icon::Sidebar, false))
            // Below the button like Back and Forward beside it, not at the mouse (#246).
            .tooltip_below(format!("{label} (Ctrl+B)"))
            .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                window.dispatch_action(Box::new(ToggleSidebar), cx);
            })
    }

    /// The pointer entered, moved over or left the column: open the full sidebar over the content
    /// once it has rested there, still, for a moment (when that is on). Moving again, clicking or
    /// leaving before then cancels it.
    fn rail_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let ticket = self.sidebar.update(cx, |s, _| s.peek.bump());
        if !hovered
            || self.sidebar.read(cx).peek.open
            || !SettingsStore::global(cx).read(cx).settings.sidebar_peek
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PEEK_OPEN).await;
            let _ = this.update(cx, |this, cx| {
                if this.sidebar.read(cx).peek.is_current(ticket) && theme::sidebar_collapsed() {
                    this.sidebar.update(cx, |s, cx| {
                        s.peek.open = true;
                        cx.notify();
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The pointer moved anywhere in the window: past the open sidebar's edge it closes after a
    /// moment; back over it, it stays.
    pub(super) fn peek_pointer_moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let peek = &self.sidebar.read(cx).peek;
        if !peek.open || peek.held {
            return;
        }
        // A favorite being dragged out of it to be removed: it stays until the drag ends.
        let outside = e.position.x > theme::sidebar_full_width()
            && !self.sidebar.read(cx).favorite_drag.pin_dragging;
        if !outside {
            // Cancels a pending close.
            self.sidebar.update(cx, |s, _| s.peek.bump());
            return;
        }
        self.close_peek_soon(cx);
    }

    /// The pointer left the window (past the open sidebar's edge or not: a pointer that went out
    /// to the left never moves over the content): the open sidebar closes after the same moment
    /// (#841). The one held open for a rename stays until the rename ends.
    pub(super) fn peek_pointer_left(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        if !sidebar.peek.open || sidebar.peek.held || sidebar.favorite_drag.pin_dragging {
            return;
        }
        self.close_peek_soon(cx);
    }

    /// Close the open sidebar after [`PEEK_CLOSE`], unless a hover change comes first.
    fn close_peek_soon(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.read(cx).peek.closing {
            return;
        }
        let ticket = self.sidebar.update(cx, |s, _| {
            let ticket = s.peek.bump();
            s.peek.closing = true;
            ticket
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PEEK_CLOSE).await;
            let _ = this.update(cx, |this, cx| {
                if this.sidebar.read(cx).peek.is_current(ticket) {
                    this.sidebar.update(cx, |s, cx| {
                        s.peek.closing = false;
                        s.peek.open = false;
                        cx.notify();
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Window-wide listener for the pointer leaving the window (Windows sends no more moves
    /// then), for [`Self::peek_pointer_left`].
    pub(super) fn watch_pointer_exit(cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let _ = this.update(cx, Self::peek_pointer_left);
                    }
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// Right click on the column: turn opening on hover on or off.
    pub(super) fn set_sidebar_peek(on: bool, cx: &mut App) {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_peek = on, cx));
    }
}

/// The column of icons, the full sidebar opened over it, and the title row of the full sidebar:
/// drawn by the sidebar, what they do to the window going through [`Sidebar::on_window`].
impl Sidebar {
    /// Vertical tabs: the sidebar top row has the Arke mark, then back, forward and refresh for the
    /// active pane (like Arc); the rest is window drag area. The mark sits on the sidebar's icon
    /// column; no name, since the taskbar and Alt+Tab already show it.
    pub(super) fn render_brand_row(&self, progress: f32, cx: &App) -> Option<gpui::Div> {
        use crate::explorer::{GoForward, Refresh, ghost_button, ghost_button_signal};
        let logo = || {
            div()
                .id("arke-sidebar-mark")
                .debug_selector(|| "arke-sidebar-mark".into())
                .flex_none()
                .size(theme::icon())
                .mr(theme::s_8() * progress)
                // The colored mark's ink sits left of the center of the image box.
                .child(div().relative().left(theme::scaled_px(1.)).child(crate::brand::sidebar_mark()))
        };
        let view = self.props.view.clone()?;
        let (can_back, can_forward, can_refresh) = view.read(cx).nav_state();
        // With animations off, a refresh that just landed tints the button instead (#612).
        let refreshed = view.read(cx).refresh_tinted();
        let nav = move |run: fn(&mut Explorer, &mut Window, &mut Context<Explorer>)| {
            let view = view.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |e, cx| run(e, window, cx));
            }
        };
        let props = &self.props;
        let (back_tip, forward_tip) = props.nav_tips.clone();
        // The navigation group's buttons put here (#707), in their order, each unless hidden
        // (while the layout editor is open, the hidden ones too, faded). Whatever is in the
        // panes' bars leaves the row the mark, the drag area and the sidebar's button.
        let editing = marks::on();
        let here: Vec<(crate::layout::Item, bool)> = SettingsStore::try_global(cx).map_or_else(
            || {
                crate::layout::Region::Nav
                    .items()
                    .iter()
                    .map(|i| (*i, false))
                    .collect()
            },
            |s| {
                let s = &s.read(cx).settings;
                crate::layout::nav_order(crate::settings::NavPlace::SidebarTop, s)
                    .into_iter()
                    .map(|i| (i, crate::layout::is_hidden(i, s)))
                    .filter(|(_, hidden)| editing || !hidden)
                    .collect()
            },
        );
        let here = if editing { here } else { Self::fitting(here) };
        // Where the layout editor finds the group's buttons and the row (`layout/marks.rs`).
        let mark = |item| marks::mark(div(), Mark::Item(item));
        let mut buttons: Vec<AnyElement> = Vec::new();
        // Keep the permanent controls together, including at the narrow end of the animation.
        let compact = self.compact();
        let pen_in_pane = !editing
            && (!props.page_shown() || props.home_open || props.computer_open || props.favorites_open)
            && SettingsStore::try_global(cx).is_some_and(|store| {
                let s = &store.read(cx).settings;
                crate::layout::nav_item_place(crate::layout::Item::EditLayout, s)
                    == crate::settings::NavPlace::PaneBar
                    && !crate::layout::is_hidden(crate::layout::Item::EditLayout, s)
            });
        let mut toggle = (!compact && !pen_in_pane).then(Workspace::sidebar_toggle);
        let spacer = || {
            super::drag_area_of("brand", self.workspace.clone())
                .h_full()
                .flex_1()
                .min_w_0()
                .into_any_element()
        };
        let grouped = toggle.is_some();
        if !here
            .iter()
            .any(|(i, _)| *i == crate::layout::Item::EditLayout)
        {
            if let Some(button) = toggle.take() {
                buttons.extend([spacer(), button.into_any_element()]);
            }
        }
        for (item, hidden) in here {
            use crate::layout::Item;
            let el = match item {
                Item::Back => self.brand_back(can_back, back_tip.clone(), cx),
                Item::Forward => mark(Item::Forward)
                    .on_mouse_down(MouseButton::Right, self.history_menu(false))
                    .child(ghost_button(
                        "forward",
                        Icon::ArrowRight,
                        can_forward,
                        forward_tip.clone(),
                        nav(|e, w, cx| e.go_forward(&GoForward, w, cx)),
                    ))
                    .into_any_element(),
                Item::Refresh => mark(Item::Refresh)
                    .on_mouse_down(MouseButton::Right, self.nav_item_menu(Item::Refresh))
                    .child(ghost_button_signal(
                        "refresh",
                        Icon::Refresh,
                        refreshed,
                        can_refresh,
                        t!("nav.refresh"),
                        nav(|e, w, cx| e.refresh(&Refresh, w, cx)),
                    ))
                    .into_any_element(),
                _ => mark(Item::EditLayout)
                    .on_mouse_down(MouseButton::Right, self.nav_item_menu(Item::EditLayout))
                    .child(crate::explorer::edit_layout_button())
                    .into_any_element(),
            };
            if item == Item::EditLayout {
                if compact {
                    continue;
                }
                if let Some(button) = toggle.take() {
                    buttons.extend([spacer(), button.into_any_element()]);
                }
            } else if progress == 0. {
                continue;
            }
            let el = div()
                .flex_none()
                .w(theme::h_ctl() * progress)
                .overflow_hidden()
                .opacity(progress)
                .child(el)
                .into_any_element();
            buttons.push(if hidden {
                div().opacity(0.35).child(el).into_any_element()
            } else {
                el
            });
        }
        Some(
            marks::mark(div(), Mark::SidebarTop)
                .w_full()
                .h(theme::h_bar())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                // Use the very same outer and inner insets as the Home row.
                .pl(self.rail_gutter(theme::s_12()) + self.row_padding())
                .pr(theme::s_8() * progress)
                .child(logo())
                .children(buttons)
                .when(!grouped, |d| d.child(spacer())),
        )
    }

    /// The buttons of the sidebar's top row a narrow sidebar has room for, beside the mark and the
    /// sidebar's own button, which they pushed out over the tabs (#985). The layout editor's goes
    /// first (it is in the menus too), then Refresh (F5), then Forward.
    fn fitting(mut here: Vec<(crate::layout::Item, bool)>) -> Vec<(crate::layout::Item, bool)> {
        use crate::layout::Item;
        let mark = theme::s_4() + theme::icon() + theme::s_8() + theme::s_2();
        let toggle = theme::s_2() + theme::h_ctl() + theme::s_8();
        let room = theme::sidebar_full_width() - theme::s_12() - mark - toggle;
        let button = theme::h_ctl() + theme::s_2();
        for item in [Item::Refresh, Item::Forward, Item::Back] {
            if button * here.len() as f32 <= room {
                break;
            }
            here.retain(|(i, _)| *i != item);
        }
        here
    }

    /// Back in the sidebar's top row: with Settings or a page with nothing before it open, it
    /// closes the page; otherwise it goes back in the active pane's history, its right click
    /// listing it.
    fn brand_back(&self, can_back: bool, tip: impl std::fmt::Display, cx: &App) -> AnyElement {
        use crate::explorer::{GoBack, ghost_button};
        let props = &self.props;
        let Some(view) = props.view.clone() else {
            return div().into_any_element();
        };
        if props.settings_open
            || props.whats_new_open
            || props.welcome_open
            || ((props.recycle_open || props.home_open || props.favorites_open) && !can_back)
        {
            // With Settings open, or a page with nothing before it, back closes
            // the page and shows the folder under it. Home and the Recycle Bin
            // with a history before them step through it like any other
            // location.
            ghost_button(
                "back",
                Icon::ArrowLeft,
                true,
                t!("nav.back"),
                self.on_window(|this, _: &ClickEvent, window, cx| {
                    // The welcome page alone: the tab it was opened from
                    // (What's new, Settings) comes back and stays.
                    if this.welcome_open() {
                        this.close_welcome(window, cx);
                        return;
                    }
                    this.close_settings(&super::settings_panel::CloseSettings, window, cx);
                    this.close_recycle(window, cx);
                    this.close_home(window, cx);
                    this.close_whats_new(window, cx);
                }),
            )
            .into_any_element()
        } else {
            // Hovering here during a drag goes back after a countdown, an escape hatch for a
            // wrong spring-open.
            marks::mark(div(), Mark::Item(crate::layout::Item::Back))
                .on_mouse_down(MouseButton::Right, self.history_menu(true))
                .child(crate::spring::back_target(
                    "sidebar",
                    crate::spring::Target::Workspace(self.workspace.clone()),
                    can_back,
                    ghost_button(
                        "back",
                        Icon::ArrowLeft,
                        can_back,
                        tip,
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            view.update(cx, |e, cx| e.go_back(&GoBack, window, cx));
                        },
                    ),
                    cx,
                ))
                .into_any_element()
        }
    }

    /// Right click on Refresh or the pen in the sidebar's top row: where else the navigation group
    /// can go, and hiding the button (R-6).
    fn nav_item_menu(
        &self,
        item: crate::layout::Item,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        self.on_window(move |this, e: &MouseDownEvent, _, cx| {
            let items = super::arrange::nav_item_menu(item, cx);
            this.open_sidebar_menu(e.position, items, cx);
        })
    }

    /// Right click on a back or forward button outside the panes: lists the active pane's
    /// folders.
    fn history_menu(
        &self,
        back: bool,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        self.on_window(move |this, e: &MouseDownEvent, _, cx| {
            let view = this.active_view().clone();
            this.open_history_menu(&view, back, e.position, cx);
        })
    }

    pub(super) fn compact_sidebar_events(
        &self,
        surface: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let peek = SettingsStore::global(cx).read(cx).settings.sidebar_peek;
        let menu = vec![(
            if peek {
                t!("sidebar.peek_off")
            } else {
                t!("sidebar.peek_on")
            }
            .into_owned()
            .into(),
            SidebarAction::SetSidebarPeek(!peek),
        )];
        surface
            .on_hover(self.on_window(|this, hovered: &bool, _, cx| {
                this.rail_hovered(*hovered, cx);
            }))
            // The rest starts over with every move; a press is a pick, not a rest.
            .on_mouse_move(self.on_window(|this, _: &gpui::MouseMoveEvent, _, cx| {
                this.rail_hovered(true, cx);
            }))
            // Heard before the button under the pointer takes the press.
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, _| {
                this.peek.bump();
            }))
            .on_mouse_down(
                MouseButton::Right,
                self.on_window(move |this, e: &MouseDownEvent, _, cx| {
                    this.open_sidebar_menu(e.position, menu.clone(), cx);
                }),
            )
    }
}

/// The new-version dot on the Settings button.
pub(super) fn update_dot(cx: &App) -> Option<AnyElement> {
    crate::update::UpdateState::has_news(cx).then(|| {
        div()
            .absolute()
            .top(crate::theme::scaled_px(6.))
            .right(crate::theme::scaled_px(6.))
            .size(crate::theme::scaled_px(7.))
            .rounded(theme::R_FULL)
            .bg(theme::signal())
            .into_any_element()
    })
}
