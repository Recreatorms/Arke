//! View options flyout, opened from the chevron at the end of the view switcher (in split panes,
//! where the switcher is hidden, from a button showing the current view). Like the Files app's
//! layout flyout, it gathers everything about how the folder is shown:
//!
//! - the layout (Details, List, Icons, Columns, Photos);
//! - Icons: the icon size slider, any size from small to 256 px (`explorer/icons.rs`); Photos:
//!   the same slider sizes the pictures (`explorer/photos.rs`);
//!   Details and List: row density (not in split panes, whose rows are tighter unless compact);
//! - switches for grouping, the Details tree, hidden items and file name extensions. Grouping is
//!   the folder's own (#478; "Group by" in the sort flyout says by what); the others are the same
//!   settings as in Settings, so every tab follows.
//!
//! Clicking outside or Esc closes it. Opened with the mouse, nothing here takes focus away from the
//! list, so the keyboard keeps working while it is open; opened from the keyboard or by a screen
//! reader, it takes the keyboard itself, as `explorer/toolbar.rs` says (#322).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Window, anchored,
    deferred, div, point, prelude::*, px, svg,
};
use rust_i18n::t;

use super::toolbar::{Choice, Mark, ToolbarStop as _, ViewSwitch};
use super::{Explorer, IconSize, ViewColumns, ViewMode, ViewPhotos};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::settings::{BrowseLayout, Density, Settings, SettingsStore};
use crate::theme;
use crate::workspace::TooltipBelowExt as _;

/// Wide enough for two layout presets side by side.
fn panel_w() -> gpui::Pixels {
    crate::theme::scaled_px(320.)
}

/// Height of a segment in the view switcher (shared with its other segments).
pub(super) fn segment_h() -> gpui::Pixels {
    crate::theme::scaled_px(22.)
}

/// The densities offered, in order.
const DENSITIES: [Density; 3] = [Density::Compact, Density::Standard, Density::Comfortable];

/// The view options flyout's own state: whether it is open, its fade out and the icon size
/// slider's drag. Only this module changes it; the toolbar and tests ask whether it is open,
/// and tests see it fading.
pub(crate) struct ViewOptions {
    open: bool,
    /// Just closed and fading out.
    pub(crate) closing: Option<crate::motion::Leaving<()>>,
    /// The icon size slider is being dragged.
    slider_drag: Rc<std::cell::Cell<bool>>,
}

impl ViewOptions {
    pub(super) fn new() -> Self {
        Self {
            open: false,
            closing: None,
            slider_drag: Rc::default(),
        }
    }

    /// The flyout is open.
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }
}

impl Explorer {
    /// Opens or closes the flyout from the keyboard or a screen reader: open, it takes the focus
    /// on the current layout.
    fn toggle_view_options_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_view_options(cx);
        let at = self
            .view_choices()
            .iter()
            .position(|choice| self.layout_selected(*choice, cx))
            .unwrap_or(0);
        self.flyout_by_key(self.view_options.open, at, "view-options", window, cx);
    }

    /// The flyout's choices in order: the layouts, then the icon size (Icons) or the row density
    /// (Details and List, not in split panes, whose rows are tighter unless compact), then the
    /// switches.
    pub(super) fn view_choices(&self) -> Vec<Choice> {
        let mode = self.view_mode;
        let mut choices: Vec<_> = BrowseLayout::ALL.into_iter().map(Choice::Preset).collect();
        if self.page() == Some(arke_core::NavPage::ThisPc) {
            return choices;
        }
        choices.extend([
            Choice::Layout(ViewMode::Columns),
            Choice::Layout(ViewMode::Photos),
        ]);
        match mode {
            // The photo wall's picture size is the icon size's slider (#289).
            ViewMode::Icons | ViewMode::Photos => choices.push(Choice::IconSize),
            ViewMode::Details | ViewMode::List if !self.pane.split => {
                choices.extend(DENSITIES.map(Choice::Density));
            }
            _ => {}
        }
        // The photo wall has its timeline instead of groups; the List view runs through the
        // list's order, without groups.
        if !matches!(mode, ViewMode::Columns | ViewMode::Photos | ViewMode::List) {
            choices.push(Choice::Switch(ViewSwitch::GroupRows));
        }
        if mode == ViewMode::Details {
            choices.push(Choice::Switch(ViewSwitch::DetailsTree));
        }
        choices.extend([
            Choice::Switch(ViewSwitch::ShowHidden),
            Choice::Switch(ViewSwitch::ShowExtensions),
        ]);
        choices
    }

    fn current_layout(&self, cx: &App) -> (ViewMode, IconSize) {
        if self.page() == Some(arke_core::NavPage::ThisPc) {
            let layout = SettingsStore::try_global(cx)
                .map_or_default(|store| store.read(cx).settings.computer_view);
            return (
                layout.mode(),
                match layout {
                    BrowseLayout::Icons(size) => size,
                    _ => IconSize::default(),
                },
            );
        }
        (self.view_mode, self.icons.size)
    }

    fn layout_selected(&self, choice: Choice, cx: &App) -> bool {
        let (mode, size) = self.current_layout(cx);
        match choice {
            Choice::Preset(BrowseLayout::Icons(s)) => mode == ViewMode::Icons && s == size,
            Choice::Preset(layout) => layout.mode() == mode,
            Choice::Layout(m) => m == mode,
            _ => false,
        }
    }

    pub(in crate::explorer) fn pick_layout(
        &mut self,
        layout: BrowseLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_browse_layout(layout, cx);
        if self.page() == Some(arke_core::NavPage::ThisPc) {
            self.close_view_options(cx);
            self.flyout_return("view-options", window, cx);
        }
    }

    pub(super) fn apply_browse_layout(&mut self, layout: BrowseLayout, cx: &mut Context<Self>) {
        if self.page() == Some(arke_core::NavPage::ThisPc) {
            SettingsStore::global(cx).update(cx, |store, cx| {
                store.update(|s| s.computer_view = layout, cx);
            });
            cx.notify();
        } else if let BrowseLayout::Icons(size) = layout {
            self.pick_icon_size(size, cx);
        } else {
            self.pick_view_mode(layout.mode(), cx);
        }
    }

    /// Opens or closes the flyout.
    pub(super) fn toggle_view_options(&mut self, cx: &mut Context<Self>) {
        if !self.close_view_options(cx) {
            // One flyout at a time.
            self.close_sort_options(cx);
            self.view_options.open = true;
            self.view_options.closing = None;
            cx.notify();
        }
    }

    /// Closes the flyout (it fades out); returns whether it was open (Esc).
    pub(super) fn close_view_options(&mut self, cx: &mut Context<Self>) -> bool {
        if !std::mem::take(&mut self.view_options.open) {
            return false;
        }
        crate::motion::Leaving::start(self, (), |this| &mut this.view_options.closing, cx);
        cx.notify();
        true
    }

    /// The flyout's button with the open flyout under it. `in_switcher`: the chevron segment at
    /// the end of the view switcher; otherwise a standalone button with the current view's icon.
    pub(super) fn render_view_options(
        &self,
        in_switcher: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.view_options.open;
        let chevron = svg()
            .path(Icon::ChevronRight.path())
            .size(theme::icon_sm())
            .text_color(if open {
                theme::text()
            } else {
                theme::text_subtle()
            })
            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                std::f32::consts::FRAC_PI_2,
            )));
        let button = div()
            .id("view-options")
            .debug_selector(|| "view-options".to_owned())
            .a11y_button(t!("view.options"))
            .a11y_open_close(open, cx.entity().downgrade(), |this, window, cx| {
                this.toggle_view_options_by_key(window, cx);
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(theme::s_2())
            .cursor_pointer()
            .when(in_switcher, |d| {
                d.w(theme::s_20())
                    .h(segment_h())
                    .rounded(crate::components::segment_radius())
            })
            .when(!in_switcher, |d| {
                d.h(theme::h_ctl_sm())
                    .px(theme::s_6())
                    .rounded(theme::r_8())
                    .child(
                        svg()
                            .path(view_icon(self.current_layout(cx).0).path())
                            .size(theme::icon())
                            .text_color(theme::text_subtle()),
                    )
            })
            .when(open, |d| d.bg(theme::wash_strong()))
            .when(!open, |d| d.hover(|s| s.bg(theme::wash())))
            .child(chevron)
            // Opens on press, like a menu; the scrim closes it again.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.toggle_view_options(cx);
                    this.flyout_return("view-options", window, cx);
                }),
            )
            .toolbar_menu("view-options", {
                let this = cx.entity().downgrade();
                move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.toggle_view_options_by_key(window, cx));
                }
            })
            .when(!open, |d| d.tooltip_below(t!("view.options")));
        let mut root = div().relative().flex_none().child(button);
        if open {
            let viewport = window.viewport_size();
            let scrim = deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("view-options-scrim")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.close_view_options(cx);
                                this.flyout_return("view-options", window, cx);
                            }),
                        ),
                ),
            )
            .with_priority(1);
            let panel = crate::motion::appear(
                div().child(self.view_options_panel(window, cx)),
                "view-options-appear",
                0.,
                -crate::motion::NUDGE,
            );
            root = root.child(scrim).child(Self::view_options_flyout(panel));
        } else if let Some(ghost) = &self.view_options.closing {
            let panel = crate::motion::leave(
                div().child(self.view_options_panel(window, cx)),
                ghost.id("view-options-leave"),
                0.,
                -crate::motion::NUDGE,
            );
            root = root.child(Self::view_options_flyout(panel));
        }
        root.into_any_element()
    }

    /// The flyout's place under its button, right-aligned and kept inside the window (the sort
    /// flyout's too).
    pub(super) fn view_options_flyout(panel: AnyElement) -> impl IntoElement + use<> {
        div()
            .absolute()
            .top(theme::h_ctl_sm() + theme::s_6())
            .right_0()
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(theme::s_8())
                        .child(panel),
                )
                .with_priority(2),
            )
    }

    fn view_options_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let settings = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .clone();
        let choices = self.view_choices();
        let mark =
            |choice: Choice| self.flyout_mark(choices.iter().position(|c| *c == choice), window);
        let mut layout_rows: Vec<AnyElement> = Vec::new();
        let layout_choices: Vec<_> = choices
            .iter()
            .copied()
            .take_while(|c| matches!(c, Choice::Layout(_) | Choice::Preset(_)))
            .collect();
        for pair in layout_choices.chunks(2) {
            let mut row = div().flex().gap(theme::s_4());
            for &choice in pair {
                let (id, icon, label) = match choice {
                    Choice::Preset(p) => (preset_id(p), view_icon(p.mode()), p.label()),
                    Choice::Layout(ViewMode::Columns) => {
                        ("vo-columns", Icon::ViewColumns, t!("settings.view_columns"))
                    }
                    Choice::Layout(ViewMode::Photos) => {
                        ("vo-photos", Icon::ViewPhotos, t!("view.photos"))
                    }
                    _ => continue,
                };
                row = row.child(layout_tile(
                    id,
                    icon,
                    self.layout_selected(choice, cx),
                    label,
                    mark(choice),
                    cx.listener(move |this, _: &ClickEvent, window, cx| match choice {
                        Choice::Preset(layout) => this.pick_layout(layout, window, cx),
                        Choice::Layout(ViewMode::Columns) => {
                            this.view_columns(&ViewColumns, window, cx);
                        }
                        Choice::Layout(ViewMode::Photos) => {
                            this.view_photos(&ViewPhotos, window, cx);
                        }
                        _ => {}
                    }),
                ));
            }
            layout_rows.push(row.into_any_element());
        }
        let size_block = if choices.contains(&Choice::IconSize) {
            Some(self.icon_size_block(mark(Choice::IconSize), cx))
        } else if choices.contains(&Choice::Density(Density::Standard)) {
            Some(density_block(
                settings.density,
                DENSITIES.map(|d| mark(Choice::Density(d))),
            ))
        } else {
            None
        };
        let grouped = self.group_choice().on;
        let this = cx.entity().downgrade();
        let toggles: Vec<AnyElement> = choices
            .iter()
            .filter_map(|&choice| match choice {
                Choice::Switch(switch) => Some(toggle_row(
                    switch,
                    switch.on(&settings, grouped),
                    this.clone(),
                    mark(choice),
                    cx,
                )),
                _ => None,
            })
            .collect();
        div()
            .id("view-options-panel")
            .a11y(gpui::Role::Dialog, t!("view.options"))
            .map(|d| self.flyout_keys(self.view_options.open, d, window, cx))
            .occlude()
            .w(panel_w())
            .max_h((window.viewport_size().height - theme::h_bar() * 2.).max(theme::h_bar()))
            .overflow_y_scroll()
            .p(theme::s_8())
            .flex()
            .flex_col()
            .gap(theme::s_4())
            .rounded(theme::r_12())
            .bg(theme::overlay())
            .shadow(theme::elev_3())
            .text_size(theme::fs_14())
            .text_color(theme::text())
            .child(section_label(t!("view.layout")))
            .children(layout_rows)
            .children(size_block)
            .when(!toggles.is_empty(), |d| {
                d.child(div().my(theme::s_4()).h(px(1.)).bg(theme::line()))
            })
            .children(toggles)
    }

    /// Icons: label with the current size, and the slider between a small and a large grid glyph.
    /// `(claim, ring)`: the keyboard is on the slider.
    fn icon_size_block(&self, (claim, ring): Mark, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let on_slide: crate::slider::OnSlide = Rc::new(move |fraction, _, cx: &mut App| {
            let size = IconSize::from_fraction(fraction);
            let _ = this.update(cx, |this, cx| {
                if this.view_mode == ViewMode::Photos {
                    this.pick_photo_size(size, cx);
                } else {
                    this.pick_icon_size(size, cx);
                }
            });
        });
        // The photo wall's slider sizes its pictures; the label says so.
        let photos = self.view_mode == ViewMode::Photos;
        let (title, value) = if photos {
            (t!("view.photo_size"), self.icons.size.photo_label())
        } else {
            (t!("view.icon_size"), self.icons.size.label())
        };
        let glyph_icon = if photos {
            Icon::ViewPhotos
        } else {
            Icon::ViewGrid
        };
        let glyph = |size: Pixels| {
            svg()
                .path(glyph_icon.path())
                .size(size)
                .flex_none()
                .text_color(theme::text_subtle())
        };
        div()
            .flex()
            .flex_col()
            .pt(theme::s_8())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(theme::s_8())
                    .child(div().flex_1().child(title.to_string()))
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(value.to_string()),
                    ),
            )
            .child(
                div()
                    .id("vo-icon-size")
                    .a11y(gpui::Role::Slider, title.to_string())
                    .when(crate::a11y::active(), |d| d.aria_value(value.to_string()))
                    .when(
                        claim,
                        gpui::StatefulInteractiveElement::aria_active_descendant,
                    )
                    .when(ring, |d| {
                        d.rounded(theme::r_4()).shadow(crate::theme::focus_ring())
                    })
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .px(theme::s_8())
                    .child(glyph(theme::icon_sm()))
                    .child(
                        div()
                            .debug_selector(|| "vo-icon-slider".to_owned())
                            .flex_1()
                            .min_w_0()
                            .child(
                                crate::slider::slider(
                                    self.icons.size.fraction(),
                                    Rc::clone(&self.view_options.slider_drag),
                                    on_slide,
                                )
                                .w_full(),
                            ),
                    )
                    .child(glyph(theme::icon())),
            )
            .into_any_element()
    }
}

const fn preset_id(layout: BrowseLayout) -> &'static str {
    match layout {
        BrowseLayout::Icons(IconSize::EXTRA_LARGE) => "vo-xl",
        BrowseLayout::Icons(IconSize::MEDIUM) => "vo-medium",
        BrowseLayout::Icons(IconSize::SMALL) => "vo-small",
        BrowseLayout::Icons(_) => "vo-icons",
        BrowseLayout::List => "vo-list",
        BrowseLayout::Details => "vo-details",
        BrowseLayout::Tiles => "vo-tiles",
        BrowseLayout::Content => "vo-content",
    }
}

pub(in crate::explorer) const fn view_icon(mode: ViewMode) -> Icon {
    match mode {
        ViewMode::Tiles | ViewMode::Icons => Icon::ViewGrid,
        ViewMode::Content => Icon::Density,
        ViewMode::Details => Icon::ViewList,
        ViewMode::Columns => Icon::ViewColumns,
        ViewMode::Photos => Icon::ViewPhotos,
        ViewMode::List => Icon::ViewFlow,
    }
}

pub(super) fn section_label(text: impl Into<String>) -> impl IntoElement {
    div()
        .px(theme::s_8())
        .pt(theme::s_4())
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .child(text.into())
}

/// One layout in the flyout: icon over its name, the current one raised like the switcher's thumb.
/// `(claim, ring)`: the keyboard is on it.
fn layout_tile(
    id: &'static str,
    icon: Icon,
    active: bool,
    label: impl Into<String>,
    (claim, ring): Mark,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: String = label.into();
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .a11y(gpui::Role::RadioButton, label.clone())
        .aria_toggled(crate::a11y::toggled(active))
        .when(
            claim,
            gpui::StatefulInteractiveElement::aria_active_descendant,
        )
        .flex_1()
        .min_w_0()
        .h(theme::h_ctl())
        .px(theme::s_6())
        .flex()
        .items_center()
        .gap(theme::s_4())
        .cursor_pointer()
        .text_size(theme::fs_12())
        .map(|d| crate::components::segment(d, active, theme::text_muted()))
        .when(ring, |d| d.shadow(crate::theme::focus_ring()))
        .on_click(on_click)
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
        .child(div().max_w_full().truncate().child(label))
}

/// One of a few choices side by side, as text in a segment of a [`Segmented`] track, read as a
/// radio button named `label`, `active` when it is the one chosen. `(claim, ring)`: the keyboard
/// is on it. Tests find it by `selector`, its text by `selector-text`.
///
/// [`Segmented`]: crate::components::Segmented
pub(super) fn text_segment(
    (id, selector, label): (gpui::ElementId, String, std::borrow::Cow<'static, str>),
    active: bool,
    (claim, ring): Mark,
    height: Pixels,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let text_id = format!("{selector}-text");
    let label = label.into_owned();
    div()
        .id(id)
        .debug_selector(move || selector)
        .a11y(gpui::Role::RadioButton, label.clone())
        .aria_toggled(crate::a11y::toggled(active))
        .when(
            claim,
            gpui::StatefulInteractiveElement::aria_active_descendant,
        )
        .flex_1()
        .min_w_0()
        .h(height)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(theme::fs_12())
        .map(|d| crate::components::segment(d, active, theme::text_muted()))
        .when(ring, |d| d.shadow(crate::theme::focus_ring()))
        .child(
            div()
                .debug_selector(move || text_id)
                .min_w_0()
                .truncate()
                .child(label),
        )
        .on_click(on_click)
}

/// Details: row density as three text segments (the same setting as in Settings). `marks`: where
/// the keyboard is, as [`DENSITIES`].
fn density_block(density: Density, marks: [Mark; 3]) -> AnyElement {
    let option = |value: Density, label: std::borrow::Cow<'static, str>| {
        let mark = DENSITIES
            .iter()
            .position(|d| *d == value)
            .map_or((false, false), |ix| marks[ix]);
        text_segment(
            (
                ("vo-density", value as usize).into(),
                format!("vo-density-{}", value as usize),
                label,
            ),
            value == density,
            mark,
            segment_h(),
            move |_, _, cx| set(cx, |st| st.density = value),
        )
    };
    div()
        .flex()
        .flex_col()
        .gap(theme::s_6())
        .pt(theme::s_8())
        .child(
            div()
                .px(theme::s_8())
                .child(t!("view.density").into_owned()),
        )
        .child(
            crate::components::Segmented::new()
                .into_div()
                .mx(theme::s_8())
                .child(option(Density::Compact, t!("density.compact")))
                .child(option(Density::Standard, t!("density.standard")))
                .child(option(Density::Comfortable, t!("density.comfortable"))),
        )
        .into_any_element()
}

/// A switch row: label (and a one-line description), an optional shortcut, the switch, `on` or
/// off, flipped through the pane `this`. `(claim, ring)`: the keyboard is on the switch.
fn toggle_row(
    switch: ViewSwitch,
    on: bool,
    this: gpui::WeakEntity<Explorer>,
    (claim, ring): Mark,
    cx: &App,
) -> AnyElement {
    let (id, label, desc, shortcut) = match switch {
        ViewSwitch::GroupRows => ("vo-group-rows", t!("settings.group_rows"), None, None),
        ViewSwitch::DetailsTree => (
            "vo-details-tree",
            t!("settings.details_tree"),
            Some(t!("view.tree_desc")),
            None,
        ),
        ViewSwitch::ShowHidden => (
            "vo-show-hidden",
            t!("settings.show_hidden"),
            None,
            crate::commands::key_now("toggle_hidden", cx),
        ),
        ViewSwitch::ShowExtensions => (
            "vo-show-extensions",
            t!("settings.show_extensions"),
            None,
            None,
        ),
    };
    // The switch is named after the row for screen readers (#322).
    let a11y = crate::a11y::active();
    let spoken = desc
        .as_ref()
        .map(|d| gpui::SharedString::from(d.to_string()));
    div()
        .flex()
        .items_center()
        .gap(theme::s_8())
        .min_h(theme::h_ctl())
        .px(theme::s_8())
        .py(theme::s_4())
        .rounded(theme::r_4())
        .when(ring, |d| d.shadow(crate::theme::focus_ring()))
        .when(a11y, |d| {
            d.child(crate::a11y::described_scope(
                gpui::SharedString::from(label.to_string()),
                spoken,
            ))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(label.into_owned())
                .children(desc.map(|desc| {
                    div()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_subtle())
                        .child(desc.into_owned())
                })),
        )
        .children(shortcut.map(crate::components::Keycap::new))
        .child(
            div().flex_none().child(match switch {
                // The folder's own (#478), not a setting.
                ViewSwitch::GroupRows => crate::components::Switch::new(id, on)
                    .claim(claim)
                    .on_toggle(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.flip_view_switch(switch, cx));
                    })
                    .into_any_element(),
                _ => crate::workspace::flyout_switch(id, on, move |s| switch.flip(s), claim),
            }),
        )
        .when(a11y, |d| d.child(crate::a11y::end_label_scope()))
        .into_any_element()
}

fn set(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    crate::settings::SettingsStore::global(cx).update(cx, |s, cx| s.update(f, cx));
}
