//! Status indicators shared by the sidebar and the This PC page.

use std::borrow::Cow;

use gpui::{AnyElement, Pixels, div, prelude::*};
use rust_i18n::t;

use crate::assets::Icon;
use crate::shell::Place;
use crate::theme;

#[derive(Clone, Copy)]
pub(crate) enum DriveBadge {
    System,
    Shared,
}

#[derive(Clone, Copy)]
pub(crate) enum DriveIconLocation {
    Sidebar,
    ThisPc,
    Properties,
}

impl DriveIconLocation {
    const fn selector(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::ThisPc => "pc",
            Self::Properties => "props",
        }
    }

    fn badge_size(self, icon_size: Pixels) -> Pixels {
        match self {
            Self::Sidebar => icon_size * 0.56,
            Self::ThisPc | Self::Properties => {
                (icon_size * 0.42).clamp(theme::scaled_px(8.), theme::scaled_px(34.))
            }
        }
    }
}

impl DriveBadge {
    pub(crate) fn for_place(place: &Place) -> [Option<Self>; 2] {
        let Some(details) = &place.drive_details else {
            return [None; 2];
        };
        [
            details.system.then_some(Self::System),
            details.shared.then_some(Self::Shared),
        ]
    }

    pub(crate) fn label(self) -> Cow<'static, str> {
        match self {
            Self::System => t!("drive.system_badge"),
            Self::Shared => t!("drive.shared_badge"),
        }
    }

    fn sticker(self, icon_size: Pixels, location: DriveIconLocation) -> AnyElement {
        let (id, icon) = match self {
            Self::System => ("system-drive-badge", Icon::Windows),
            Self::Shared => ("shared-drive-badge", Icon::Globe),
        };
        let size = location.badge_size(icon_size);
        let surface = location.selector();
        let edge = -icon_size * 0.07;
        let windows = matches!(self, Self::System);
        let borderless = windows && matches!(location, DriveIconLocation::Sidebar);
        let (fill, ink, radius) = if windows {
            (theme::signal(), theme::on_signal(), size * 0.24)
        } else {
            (theme::surface(), theme::text(), size * 0.5)
        };
        div()
            .id(id)
            .debug_selector(move || format!("{surface}-{id}"))
            .absolute()
            .bottom(icon_size * 0.13)
            .when(windows, |badge| badge.left(edge))
            .when(!windows, |badge| badge.right(edge))
            .flex()
            .items_center()
            .justify_center()
            .size(size)
            .rounded(radius)
            .bg(fill)
            .when(!borderless, |badge| {
                badge.border_1().border_color(if windows {
                    theme::surface()
                } else {
                    theme::line_strong()
                })
            })
            .child(crate::assets::tinted(
                icon,
                size * if borderless { 0.88 } else { 0.8 },
                ink,
            ))
            .tooltip(crate::workspace::tooltip(self.label().into_owned()))
            .into_any_element()
    }
}

pub(crate) fn with_drive_badges(
    visual: AnyElement,
    size: Pixels,
    badges: [Option<DriveBadge>; 2],
    location: DriveIconLocation,
) -> AnyElement {
    if badges.iter().all(Option::is_none) {
        return visual;
    }
    let surface = location.selector();
    div()
        .debug_selector(move || format!("{surface}-drive-icon"))
        .relative()
        .flex_none()
        .size(size)
        .child(visual)
        .children(
            badges
                .into_iter()
                .flatten()
                .map(|badge| badge.sticker(size, location)),
        )
        .into_any_element()
}
