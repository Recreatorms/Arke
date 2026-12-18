//! Drawing the window: the title bar, the item at the top with its quick actions, the cards
//! in one or two columns, and the footer.

use arke_core::filetype::FileKind;
use gpui::{
    AnyElement, App, ClickEvent, Context, FocusHandle, Focusable, IntoElement, ObjectFit, Render,
    Window, WindowControlArea, div, img, prelude::*, px, svg,
};
use rust_i18n::t;

use super::cards::button;
use super::{
    CONTEXT, EST_ACTIONS, EST_FOOTER, EST_GAP, EST_LINE, EST_NAME, EST_TITLE, HERO_H, NextControl,
    PrevControl, Properties, Row, is_drive_root, sc,
};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::chrome::ChromeExt as _;
use crate::drive_badges::{DriveBadge, DriveIconLocation, with_drive_badges};
use crate::explorer::{caption_group, entry_icon, kind_icon};
use crate::theme::{self, UiFont as _};

/// From this width on the cards sit in two columns, below it in one.
const TWO_COLUMNS_FROM: f32 = 680.;
/// Picture or icon of the item at the top.
const HERO: gpui::Pixels = px(96.);
const HERO_ICON: gpui::Pixels = px(56.);

impl Focusable for Properties {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(super) fn action(
    id: &'static str,
    icon: Icon,
    label: impl std::fmt::Display,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    crate::components::Button::new(id, label.to_string())
        .icon(icon)
        .in_row()
        .key_stop()
        .on_click(on_click)
        .into_any_element()
}

impl Properties {
    /// The picture or icon, the name, what is worth knowing about the item and the quick actions.
    #[expect(
        clippy::too_many_lines,
        reason = "one layout: picture, name and summary"
    )]
    fn hero(&self, cx: &mut Context<Self>) -> (AnyElement, f32) {
        let loaded = self.loaded.as_ref();
        let single = self.single();
        let drive = self.is_drive();
        let badges = loaded
            .zip(single)
            .filter(|_| drive)
            .and_then(|(loaded, row)| {
                loaded
                    .places
                    .iter()
                    .find(|place| arke_core::path::same(&place.path, &row.path))
            })
            .map_or([None; 2], DriveBadge::for_place);
        let picture = loaded.is_some_and(|l| l.picture);
        let inner: AnyElement = match (loaded.and_then(|l| l.icon.clone()), single) {
            (Some(image), _) if picture => img(image)
                .debug_selector(|| "props-picture".to_owned())
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            (Some(image), _) => img(image)
                .debug_selector(|| "props-icon".to_owned())
                .size(HERO_ICON)
                .into_any_element(),
            (None, Some(_)) if drive => svg()
                .path(Icon::Drive.path())
                .size(HERO_ICON)
                .text_color(theme::text_muted())
                .into_any_element(),
            (None, Some(row)) => entry_icon(&row.entry, px(60.)),
            (None, None) => kind_icon(
                if !self.rows().is_empty() && self.rows().iter().all(|r| r.entry.is_dir_like()) {
                    FileKind::Folder
                } else {
                    FileKind::Other
                },
                px(60.),
            ),
        };
        let thumb = div()
            .id("props-hero")
            .debug_selector(|| "props-hero".to_owned())
            .size(HERO)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(theme::r_12())
            .bg(theme::card())
            .border_1()
            .border_color(theme::line())
            .when(picture, |d| d.shadow(theme::elev_1()))
            .child(with_drive_badges(
                inner,
                HERO_ICON,
                badges,
                DriveIconLocation::Properties,
            ));
        #[cfg(windows)]
        let thumb = if !self.is_drive() && self.pages().contains(&super::PropertyPage::Customize) {
            use crate::keynav::KeyStop as _;
            thumb.relative().group("folder-icon").cursor_pointer().key_stop()
                .a11y(gpui::Role::Button,t!("props.choose_icon"))
                .on_click(cx.listener(|this,_,window,cx|this.open_icons(window,cx)))
                .child(div().absolute().bottom_0().left_0().right_0().text_center()
                    .bg(theme::frame_solid()).text_size(theme::fs_12()).invisible()
                    .group_hover("folder-icon",gpui::Styled::visible)
                    .child(t!("props.choose_icon").into_owned()))
        } else { thumb };
        let editable = !self.is_archived() && !self.sheet_dirty && single.is_some_and(|r| !is_drive_root(&r.path));
        let title: AnyElement = if editable {
            div()
                .id("props-name")
                .debug_selector(|| "props-name".to_owned())
                .w_full()
                .min_w_0()
                .h(theme::h_ctl())
                .px(theme::s_8())
                .flex()
                .items_center()
                .rounded(theme::r_8())
                .bg(theme::surface())
                .border_1()
                .border_color(if self.name_error.is_some() {
                    theme::danger()
                } else {
                    theme::line_strong()
                })
                .text_size(theme::fs_15())
                // The field is named "Name" for screen readers (`text_input.rs`).
                .when(crate::a11y::active(), |d| {
                    d.child(crate::a11y::label_scope(t!("col.name").into_owned().into()))
                })
                .child(self.name_input.clone())
                .when(crate::a11y::active(), |d| {
                    d.child(crate::a11y::end_label_scope())
                })
                .into_any_element()
        } else {
            let text = match (single, loaded.and_then(|l| l.drive.as_ref())) {
                (_, Some(d)) if !d.label.is_empty() => format!("{} ({})", d.label, self.name),
                (Some(_), _) => self.name.clone(),
                _ => tn!("props.items", self.targets.len()).into_owned(),
            };
            // Read out as the window's heading: the name has no field to be read from here.
            div()
                .id("props-title")
                .a11y_lazy(gpui::Role::Heading, || {
                    let statuses: Vec<_> = badges
                        .into_iter()
                        .flatten()
                        .map(DriveBadge::label)
                        .collect();
                    crate::a11y::item_label(&text, &statuses)
                })
                .w_full()
                .min_w_0()
                .text_size(theme::fs_20())
                .font_weight(theme::FW_STRONG)
                .text_color(theme::text())
                .truncate()
                .child(text)
                .into_any_element()
        };
        let lines = self.summary();
        let actions = self.actions(cx);
        let height = (EST_NAME
            + lines.len() as f32 * EST_LINE
            + actions.as_ref().map_or(0., |(_, h)| h + 8.))
        .max(HERO_H);
        let element = div()
            .flex()
            .items_start()
            .gap(theme::s_16())
            .child(thumb)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(theme::s_6())
                    .child(title)
                    .when_some(self.name_error.as_ref(), |d, e| {
                        d.child(
                            div()
                                .id("props-name-error")
                                .debug_selector(|| "props-name-error".to_owned())
                                .a11y_live(gpui::Role::Alert, e.clone())
                                .text_size(theme::fs_12())
                                .text_color(theme::danger())
                                .child(e.clone()),
                        )
                    })
                    .children(lines.into_iter().enumerate().map(|(ix, line)| {
                        let spoken = line.clone();
                        div()
                            .id(("props-summary", ix))
                            .a11y_text(move || spoken)
                            .text_size(theme::fs_13())
                            .text_color(theme::text_muted())
                            .child(line)
                    }))
                    .children(actions.map(|(a, _)| div().pt(theme::s_4()).child(a))),
            )
            .into_any_element();
        (element, height)
    }

    /// Open, Copy path, ... for what is shown.
    fn actions(&self, cx: &mut Context<Self>) -> Option<(AnyElement, f32)> {
        self.loaded.as_ref()?;
        let single = self.single();
        let mut row = div().flex().flex_wrap().gap(theme::s_8());
        // A file in an archive is opened from the list, which unpacks it first.
        let packed = |item: &&Row| !item.entry.is_dir_like() && self.is_archived();
        if let Some(item) = single.filter(|item| !packed(item)) {
            row = row.child(action(
                "props-act-open",
                Icon::Open,
                t!("props.act_open"),
                cx.listener(|this, _: &ClickEvent, _, cx| this.open_item(cx)),
            ));
            if item.entry.is_dir_like() && !self.is_drive() {
                row = row.child(action(
                    "props-act-tab",
                    Icon::TabOpen,
                    t!("menu.open_in_new_tab"),
                    cx.listener(|this, _: &ClickEvent, _, cx| this.open_in_new_tab(cx)),
                ));
            } else if !item.entry.is_dir_like() {
                row = row.child(action(
                    "props-act-with",
                    Icon::OpenWith,
                    t!("props.act_open_with"),
                    cx.listener(|this, _: &ClickEvent, window, _| this.change_app(window)),
                ));
            }
        }
        row = row.child(action(
            "props-act-copy",
            Icon::CopyPath,
            t!("menu.copy_path"),
            cx.listener(|this, _: &ClickEvent, _, _| this.copy_path()),
        ));
        if let Some(item) = single {
            if self.is_local_volume(&item.path) {
                let path = item.path.clone();
                row = row.child(action(
                    "props-act-cleanup",
                    Icon::Trash,
                    t!("menu.disk_cleanup"),
                    cx.listener(move |this, _: &ClickEvent, _, _| this.disk_cleanup(path.clone())),
                ));
            } else if item.entry.is_dir_like() && !self.is_drive() {
                let pinned = self.is_favorite(cx);
                row = row.child(action(
                    "props-act-fav",
                    Icon::Pin,
                    if pinned {
                        t!("props.act_unfavorite")
                    } else {
                        t!("props.act_favorite")
                    },
                    cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_favorite(cx)),
                ));
            } else if !item.entry.is_dir_like() {
                let path = item.path.clone();
                row = row.child(action(
                    "props-act-show",
                    Icon::External,
                    t!("props.act_show"),
                    cx.listener(move |_, _: &ClickEvent, _, cx| Self::reveal(&path, cx)),
                ));
            }
        }
        let error = self.action_error.as_ref().map(|e| {
            div()
                .id("props-action-error")
                .debug_selector(|| "props-action-error".to_owned())
                .a11y_live(gpui::Role::Alert, e.clone())
                .text_size(theme::fs_12())
                .text_color(theme::danger())
                .child(e.clone())
        });
        let height = EST_ACTIONS + if error.is_some() { 20. } else { 0. };
        Some((
            div()
                .flex()
                .flex_col()
                .gap(theme::s_6())
                .child(row)
                .children(error)
                .into_any_element(),
            height,
        ))
    }

    pub(super) fn title_bar(&self, window: &Window, cx: &App) -> AnyElement {
        let title = self.title();
        div()
            .flex_none()
            .h(px(EST_TITLE))
            .flex()
            .items_center()
            .child(
                div()
                    .id("props-titlebar")
                    .caption_area(WindowControlArea::Drag)
                    .flex_1()
                    .h_full()
                    .px(theme::s_16())
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        svg()
                            .path(Icon::Info.path())
                            .size(theme::icon())
                            .flex_none()
                            .text_color(theme::text_muted()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs_13())
                            .text_color(theme::text_muted())
                            .child(title),
                    ),
            )
            .child(div().px(theme::s_8()).child(caption_group(window, cx, px(EST_TITLE))))
            .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(windows)]
        if let Some(actions) = self.permissions_footer(cx) {
            return div().flex_none().px(theme::s_16()).py(theme::s_12()).child(actions).into_any_element();
        }
        div()
            .flex_none()
            .px(theme::s_16())
            .py(theme::s_12())
            .flex()
            .flex_col()
            .gap(theme::s_6())
            .when_some(self.native_error.as_ref(), |d, e| {
                d.child(
                    div()
                        .id("props-native-error")
                        .debug_selector(|| "props-native-error".to_owned())
                        .a11y_live(gpui::Role::Alert, e.clone())
                        .text_size(theme::fs_12())
                        .text_color(theme::danger())
                        .child(e.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .gap(theme::s_8())
                            .when(cfg!(windows) && !self.is_archived() && self.page == super::PropertyPage::General && self.network.as_ref().is_none_or(|d| d.has_native()), |d| {
                                d.child(button(
                                    "props-native",
                                    t!("props.windows_properties"),
                                    cx.listener(|this, _: &ClickEvent, window, _| {
                                        this.windows_properties(window);
                                    }),
                                ))
                            })
                            .when(self.sheet_dirty, |d| {
                                d.child(button(
                                    "props-apply",
                                    t!("props.apply"),
                                    cx.listener(|this, _, window, cx| {
                                        window.focus(&this.page_focus, cx);
                                        this.apply_sheet();
                                    }),
                                ))
                            }),
                    )
                    .child(button(
                        "props-close",
                        if self.sheet_dirty {
                            t!("props.cancel")
                        } else {
                            t!("props.close")
                        },
                        cx.listener(|this, _: &ClickEvent, window, _| this.close_window(window)),
                    )),
            )
            .into_any_element()
    }
}

impl Render for Properties {
    #[expect(
        clippy::too_many_lines,
        reason = "one layout: hero, the two columns of cards, footer"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The window's own frame: whether it builds names for a screen reader is its own state,
        // not that of the window drawn before it.
        crate::a11y::sync(window);
        crate::redraw::drawing(cx.entity_id());
        self.sync_rename_keys(window, cx);
        // Screen readers (and the taskbar) name the window by its title: it follows a rename, as
        // the title bar drawn below does.
        let title = self.title();
        if title != self.shown_title {
            window.set_window_title(&title);
            self.shown_title = title;
        }
        #[cfg(windows)]
        if self.gallery.is_some() {
            return self.icon_gallery(window,cx).into_any_element();
        }
        let columns = f32::from(window.bounds().size.width) >= sc(TWO_COLUMNS_FROM);
        self.columns.set(if columns { 2 } else { 1 });
        let mut estimate = EST_TITLE + EST_FOOTER + 8. + 32.;
        let show_tabs = !self.pages().is_empty();
        #[cfg(windows)]
        if show_tabs {
            self.prepare_sheet(window);
        }
        if show_tabs {
            estimate += 48.;
        }
        let general = self.page == super::PropertyPage::General;
        let body = if let Some(device) = &self.network {
            let (body, height) = self.network_body(device, columns, cx);
            estimate += height;
            body
        } else if self.page == super::PropertyPage::Sharing && arke_core::net::is_wsl(&self.targets[0].0) {
            self.wsl_access(cx)
        } else if matches!(self.page,super::PropertyPage::Security|super::PropertyPage::Sharing) {
            self.access_page(window,cx)
        } else if !general {
            self.detail_page(cx)
        } else if self.loaded.is_some() {
            let (hero, hero_h) = self.hero(cx);
            estimate += hero_h + EST_GAP;
            let general = self.general_card(cx);
            let time = self.time_card();
            // A drive has no attributes to set here, nor has anything in an archive.
            let settable = !self.is_drive() && !self.is_archived();
            let security = settable.then(|| self.security_card(cx));
            let space = self.space_card();
            let mut left = vec![general];
            #[cfg(windows)]
            if self.is_drive() && let Some(data) = self.page_data.get(&super::PropertyPage::General) {
                for (i, section) in data.iter().enumerate() {
                    left.push((self.section(i, section, cx), EST_GAP + 48. + section.rows.len() as f32 * 40.));
                }
            }
            let mut right: Vec<_> = time.into_iter().collect();
            // Folder contents arrive asynchronously. Anchor cards by object type, not height.
            if self.targets.iter().any(|(_, directory)| *directory) {
                left.extend(security);
            } else {
                right.extend(security);
            }
            right.extend(space);
            let stack = |cards: Vec<(AnyElement, f32)>| {
                let height = cards.iter().map(|(_, h)| h).sum::<f32>();
                let element = div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .children(cards.into_iter().map(|(c, _)| c));
                (element, height)
            };
            let (left, left_h) = stack(left);
            let (right, right_h) = stack(right);
            let grid = if columns {
                estimate += left_h.max(right_h);
                div()
                    .flex()
                    .items_start()
                    .gap(theme::s_16())
                    .child(
                        left.id("props-col-left")
                            .debug_selector(|| "props-col-left".to_owned())
                            .flex_1()
                            .min_w_0(),
                    )
                    .when(right_h > 0., |d| {
                        d.child(
                            right
                                .id("props-col-right")
                                .debug_selector(|| "props-col-right".to_owned())
                                .flex_1()
                                .min_w_0(),
                        )
                    })
            } else {
                estimate += left_h + right_h + if right_h > 0. { EST_GAP } else { 0. };
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .child(
                        left.id("props-col-left")
                            .debug_selector(|| "props-col-left".to_owned()),
                    )
                    .when(right_h > 0., |d| d.child(right))
            };
            div()
                .flex()
                .flex_col()
                .gap(theme::s_12())
                .child(hero)
                .child(grid)
                .into_any_element()
        } else {
            estimate += 120.;
            div()
                .text_size(theme::fs_13())
                .text_color(theme::text_muted())
                .child(t!("props.calculating").to_string())
                .into_any_element()
        };
        // Worked out in sizes at 100%.
        if general {
            self.estimate.set(sc(estimate));
            self.fit_window(window, cx);
        }
        div()
            .id("properties")
            // The window's keys are here from the start: a screen reader is told it is in the
            // Properties of the item, not just in a window with nothing focused (#795).
            .a11y_lazy(gpui::Role::Dialog, || self.title())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            // Tab and Shift+Tab go round the window's controls: the name, the actions, the
            // links, the check boxes and the buttons (#795). Not `keynav::next`: its scrolling
            // into view follows the page that set it last, which may be in another window, and
            // this window is sized to show its content.
            .on_action(|_: &NextControl, window, cx| window.focus_next(cx))
            .on_action(|_: &PrevControl, window, cx| window.focus_prev(cx))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::frame())
            .ui_font()
            .text_size(theme::fs_13())
            .text_color(theme::text())
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mx(theme::s_8())
                    .rounded(theme::r_12())
                    .bg(theme::paper())
                    .overflow_hidden()
                    .flex().flex_col()
                    .when(show_tabs, |d| d.child(self.page_tabs(window, cx)))
                    .child(
                        div()
                            .id(("props-scroll", self.page as usize))
                            .flex_1().min_h_0()
                            .overflow_y_scroll()
                            .p(theme::s_16())
                            .child(body),
                    ),
            )
            .child(self.footer(cx))
            .children(self.rename_question(window, cx))
            // Over everything: the edges that resize the window where the system doesn't.
            .children(crate::chrome::resize_frame(window)).into_any_element()
    }
}
