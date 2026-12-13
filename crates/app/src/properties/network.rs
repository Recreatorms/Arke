//! Network properties are snapshots of the shell item, not filesystem queries.
use arke_core::remote::RemoteUrl;
use gpui::{AnyElement, Context, div, img, prelude::*, px, svg};
use rust_i18n::t;

use super::cards::{card, field, text_value};
use super::view::action;
use super::{EST_GAP, Properties};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::home::network::Device;
use crate::theme;

struct Fact {
    id: &'static str,
    label: String,
    value: Option<String>,
    link: bool,
}

impl Fact {
    fn new(id: &'static str, label: impl ToString, value: Option<&str>) -> Self {
        Self {
            id,
            label: label.to_string(),
            value: value.filter(|v| !v.trim().is_empty()).map(str::to_owned),
            link: false,
        }
    }

    fn link(id: &'static str, label: impl ToString, value: &str) -> Self {
        Self {
            link: true,
            ..Self::new(id, label, Some(value))
        }
    }
}

// URL fields come from other machines. Never forward a shell verb or a local path.
fn web_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !authority.is_empty()
        && !authority.contains('@')
        && !authority.starts_with(':')
        && !value.contains(['\\', '"'])
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Device {
    pub(super) fn title(&self) -> String {
        format!("{} - {}", self.name, t!("menu.properties"))
    }

    pub(super) fn has_native(&self) -> bool {
        #[cfg(windows)]
        {
            self.native.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub(crate) fn webpage(&self) -> Option<&str> {
        #[cfg(windows)]
        {
            self.native
                .as_ref()?
                .details
                .webpage
                .as_deref()
                .filter(|url| web_url(url))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn facts(&self) -> (Vec<Fact>, Vec<Fact>) {
        let mut info = Vec::new();
        let mut diagnostics = Vec::new();
        if !self.category.is_empty() {
            info.push(Fact::new(
                "network-category",
                t!("net.category"),
                Some(&self.category),
            ));
        }
        if let Some(path) = self.path.as_deref() {
            if let Some(url) = RemoteUrl::from_path(path) {
                info.push(Fact::new("network-host", t!("net.host"), Some(&url.host)));
                info.push(Fact::new(
                    "network-port",
                    t!("net.port"),
                    Some(&url.port.to_string()),
                ));
                if let Some(user) = &url.user {
                    info.push(Fact::new("network-user", t!("net.user"), Some(user)));
                }
                info.push(Fact::new(
                    "network-folder",
                    t!("net.folder"),
                    Some(&url.path),
                ));
                return (info, diagnostics);
            }
            info.push(Fact::new(
                "network-address",
                t!("a11y.address"),
                path.to_str(),
            ));
            info.push(Fact::new(
                "network-protocol",
                t!("net.protocol"),
                Some("SMB"),
            ));
        }
        #[cfg(windows)]
        if let Some(native) = &self.native {
            let d = &native.details;
            let peripheral = self.path.is_none();
            for (id, label, value) in [
                (
                    "network-manufacturer",
                    t!("net.manufacturer"),
                    &d.manufacturer,
                ),
                ("network-model", t!("net.model"), &d.model),
                (
                    "network-model-number",
                    t!("net.model_number"),
                    &d.model_number,
                ),
            ] {
                if peripheral || value.is_some() {
                    info.push(Fact::new(id, label, value.as_deref()));
                }
            }
            for (id, label, value) in [
                ("network-webpage", t!("net.webpage"), &d.webpage),
                (
                    "network-manufacturer-url",
                    t!("net.manufacturer_url"),
                    &d.manufacturer_url,
                ),
                ("network-model-url", t!("net.model_url"), &d.model_url),
            ] {
                if let Some(url) = value.as_deref().filter(|url| web_url(url)) {
                    info.push(Fact::link(id, label, url));
                } else if peripheral && id == "network-webpage" {
                    info.push(Fact::new(id, label, None));
                }
            }
            for (id, label, value) in [
                ("network-ip", t!("net.ip"), &d.ip),
                ("network-mac", t!("net.mac"), &d.mac),
                ("network-serial", t!("net.serial"), &d.serial),
                ("network-unique-id", t!("net.unique_id"), &d.unique_id),
            ] {
                if peripheral || value.is_some() || id == "network-ip" || id == "network-mac" {
                    diagnostics.push(Fact::new(id, label, value.as_deref()));
                }
            }
        }
        (info, diagnostics)
    }

    pub(crate) fn copy_details(&self) -> String {
        let mut lines = vec![self.name.clone()];
        let (info, diagnostics) = self.facts();
        for fact in info.into_iter().chain(diagnostics) {
            if let Some(value) = fact.value {
                lines.push(format!("{}: {value}", fact.label));
            }
        }
        lines.join("\r\n")
    }
}

fn section(icon: Icon, label: String, facts: Vec<Fact>) -> (AnyElement, f32) {
    let rows = facts
        .into_iter()
        .map(|fact| {
            let value = match fact.value {
                Some(url) if fact.link => crate::components::Button::new(fact.id, url.clone())
                    .icon(Icon::External)
                    .in_row()
                    .key_stop()
                    .tooltip(crate::workspace::tooltip(url.clone()))
                    .on_click(move |_, _, cx| crate::workspace::update_page::open_url(&url, cx))
                    .into_any_element(),
                Some(value) if value.chars().count() > 22 => div()
                    .id(fact.id)
                    .debug_selector(move || fact.id.to_owned())
                    .a11y_row_text(value.clone().into())
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .tooltip(crate::workspace::tooltip(value.clone()))
                    .child(value)
                    .into_any_element(),
                Some(value) => text_value(fact.id, value),
                None => div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child(t!("net.unavailable").into_owned())
                    .into_any_element(),
            };
            field(fact.label, value, 42.)
        })
        .collect();
    card(icon, label, rows)
}

impl Properties {
    pub(super) fn title(&self) -> String {
        self.network
            .as_ref()
            .map_or_else(|| super::window::window_title(&self.targets), Device::title)
    }

    pub(super) fn network_body(
        &self,
        device: &Device,
        columns: bool,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let image = match device.image.clone() {
            Some(image) => img(image).size(px(56.)).into_any_element(),
            None => svg()
                .path(
                    if device.path.is_some() {
                        Icon::KfDesktop
                    } else {
                        Icon::Globe
                    }
                    .path(),
                )
                .size(px(48.))
                .text_color(theme::text_muted())
                .into_any_element(),
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(theme::s_8())
            .child(action(
                "network-copy-details",
                Icon::Copy,
                t!("net.copy_details"),
                cx.listener(|this, _, _, _| {
                    if let Some(device) = &this.network {
                        this.copy_text(device.copy_details());
                    }
                }),
            ))
            .when_some(device.path.clone(), |d, path| {
                d.child(action(
                    "network-copy-address",
                    Icon::CopyPath,
                    t!("net.copy_address"),
                    cx.listener(move |this, _, _, _| this.copy_text(path.display().to_string())),
                ))
            });
        let header = div()
            .flex()
            .items_center()
            .gap(theme::s_16())
            .child(
                div()
                    .size(px(96.))
                    .rounded(theme::r_12())
                    .bg(theme::card())
                    .border_1()
                    .border_color(theme::line())
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(image),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .id("network-device-name")
                            .debug_selector(|| "network-device-name".to_owned())
                            .a11y_lazy(gpui::Role::Heading, || device.name.clone())
                            .min_w_0()
                            .truncate()
                            .tooltip(crate::workspace::tooltip(device.name.clone()))
                            .text_size(theme::fs_20())
                            .font_weight(theme::FW_STRONG)
                            .text_color(theme::text())
                            .child(device.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .text_color(theme::text_muted())
                            .child(t!("net.device").into_owned()),
                    )
                    .child(buttons),
            );
        let (info, diagnostics) = device.facts();
        let (left, mut height) = section(Icon::Info, t!("net.device_info").into_owned(), info);
        let mut grid = div()
            .flex()
            .when(!columns, |d| d.flex_col())
            .gap(theme::s_16())
            .items_start()
            .child(
                div()
                    .min_w_0()
                    .when(columns, |d| d.flex_1())
                    .when(!columns, |d| d.w_full())
                    .child(left),
            );
        if !diagnostics.is_empty() {
            let (right, right_h) =
                section(Icon::Globe, t!("net.diagnostics").into_owned(), diagnostics);
            height = if columns {
                height.max(right_h)
            } else {
                height + right_h + EST_GAP
            };
            grid = grid.child(
                div()
                    .min_w_0()
                    .when(columns, |d| d.flex_1())
                    .when(!columns, |d| d.w_full())
                    .child(right),
            );
        }
        (
            div()
                .debug_selector(|| "network-properties".to_owned())
                .flex()
                .flex_col()
                .gap(theme::s_16())
                .child(header)
                .child(grid)
                .into_any_element(),
            height + 96. + EST_GAP,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_links_are_only_web_links() {
        for url in [
            "https://example.test/",
            "http://192.168.1.1:8080/",
            "http://[::1]/",
        ] {
            assert!(web_url(url));
        }
        for url in [
            "file:///C:/",
            "ms-settings:network",
            "https:///x",
            "http://a@b",
            "http://a\\b",
            "https://a \r\n",
        ] {
            assert!(!web_url(url));
        }
    }
}
