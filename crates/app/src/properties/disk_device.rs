use super::{
    Msg, Properties, PropertyPage,
    page_content::{Interaction, Row},
};
use crate::{
    components::{Button, ButtonVariant},
    explorer::spawn_thread,
    theme,
};
use gpui::{AnyElement, Context, div, prelude::*};
use rust_i18n::t;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Deserialize)]
pub(super) struct Disk {
    name: String,
    id: String,
    number: u32,
    serial: String,
}
#[derive(Deserialize)]
pub(super) struct Field {
    label: String,
    value: String,
}
pub(super) enum Response {
    List(Vec<Disk>),
    Fields(Vec<Field>),
}
pub(super) struct Device {
    epoch: u64,
    model: String,
    disks: Vec<Disk>,
    selected: Option<usize>,
    page: &'static str,
    data: BTreeMap<&'static str, Result<Vec<Field>, String>>,
    pending: Vec<&'static str>,
}

fn query(model: &str, id: &str, page: &str) -> Result<Response, String> {
    let result = crate::platform::windows::system_powershell()
        .and_then(|mut cmd| {
            cmd.arg(include_str!("disk_device.ps1"))
                .env("ARKE_DEVICE_MODEL", model)
                .env("ARKE_DEVICE_ID", id)
                .env("ARKE_DEVICE_PAGE", page)
                .output()
        })
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_owned());
    }
    if page == "list" {
        serde_json::from_slice(&result.stdout).map(Response::List)
    } else {
        serde_json::from_slice(&result.stdout).map(Response::Fields)
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads the physical disk named by ARKE_TEST_DISK_MODEL"]
    fn selected_device_supplies_each_properties_page() {
        let model = std::env::var("ARKE_TEST_DISK_MODEL").unwrap();
        let Response::List(disks) = query(&model, "", "list").unwrap() else {
            panic!("disk list expected")
        };
        let disk = disks.first().expect("selected physical disk");
        for page in ["general", "volumes", "driver", "details", "events"] {
            let Response::Fields(fields) = query(&model, &disk.id, page).unwrap() else {
                panic!("fields expected")
            };
            if page != "events" {
                assert!(!fields.is_empty(), "{page}");
            }
        }
    }
}

impl Properties {
    pub(super) fn open_device(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self
            .page_data
            .get(&PropertyPage::Hardware)
            .into_iter()
            .flatten()
            .flat_map(|s| &s.rows)
            .find_map(|r| match r {
                Row::Table {
                    id: 1412,
                    rows,
                    selected: Some(i),
                    ..
                } => rows.get(*i)?.first().cloned(),
                _ => None,
            })
        else {
            return;
        };
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.device = Some(Device {
            epoch: NEXT.fetch_add(1, Ordering::Relaxed),
            model,
            disks: vec![],
            selected: None,
            page: "list",
            data: BTreeMap::new(),
            pending: vec![],
        });
        self.load_device("list", cx);
    }

    fn load_device(&mut self, page: &'static str, cx: &mut Context<Self>) {
        let Some(device) = &mut self.device else {
            return;
        };
        device.page = page;
        cx.notify();
        if device.pending.contains(&page) || device.data.get(page).is_some_and(Result::is_ok) {
            return;
        }
        device.data.remove(page);
        device.pending.push(page);
        let epoch = device.epoch;
        let model = device.model.clone();
        let id = device
            .selected
            .map(|i| device.disks[i].id.clone())
            .unwrap_or_default();
        let tx = self.tx.clone();
        spawn_thread("properties-disk-device", move || {
            let _ = tx.send(Msg::Device(epoch, page, query(&model, &id, page)));
        });
    }

    pub(super) fn device_result(
        &mut self,
        epoch: u64,
        page: &'static str,
        result: Result<Response, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.device.as_mut().filter(|d| d.epoch == epoch) else {
            return;
        };
        d.pending.retain(|p| *p != page);
        match result {
            Ok(Response::List(disks)) => {
                d.disks = disks;
                if d.disks.len() == 1 {
                    d.selected = Some(0);
                    self.load_device("general", cx);
                } else if d.disks.is_empty() {
                    d.data.insert(page, Err(t!("device.missing").into_owned()));
                }
            }
            Ok(Response::Fields(fields)) => {
                d.data.insert(page, Ok(fields));
            }
            Err(error) => {
                d.data.insert(page, Err(error));
            }
        }
        cx.notify();
    }

    pub(super) fn device_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.device.as_ref()?;
        let mut top = div()
            .flex()
            .items_center()
            .gap(theme::s_12())
            .child(
                Button::new("disk-device-back", t!("nav.back"))
                    .key_stop()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.device = None;
                        cx.notify();
                    })),
            )
            .child(div().font_weight(theme::FW_STRONG).child(d.model.clone()));
        if d.selected.is_some() && d.disks.len() == 1 {
            top = top.child(
                Button::new("disk-device-manage", t!("device.manage"))
                    .key_stop()
                    .on_click(cx.listener(|v, _, _, _| {
                        if let Some(host) = &v.sheet {
                            host.act(PropertyPage::Hardware, Interaction::Press(1420));
                        }
                    })),
            );
        }
        let mut body = div().flex().flex_col().gap(theme::s_12()).child(top);
        if d.selected.is_some() {
            let mut tabs = div().flex().flex_wrap().gap(theme::s_6());
            for (page, key) in [
                ("general", "props.general"),
                ("volumes", "device.volumes"),
                ("driver", "device.driver"),
                ("details", "device.details"),
                ("events", "device.events"),
            ] {
                tabs = tabs.child(
                    Button::new(page, t!(key))
                        .in_row()
                        .key_stop()
                        .variant(if d.page == page {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .on_click(cx.listener(move |v, _, _, cx| v.load_device(page, cx))),
                );
            }
            body = body.child(tabs);
        } else {
            for (i, disk) in d.disks.iter().enumerate() {
                body = body.child(
                    Button::new(
                        ("physical-disk", i),
                        format!("{} · #{} · {}", disk.name, disk.number, disk.serial),
                    )
                    .key_stop()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(d) = &mut v.device {
                            d.selected = Some(i);
                        }
                        v.load_device("general", cx);
                    })),
                );
            }
        }
        let page = d.page;
        if d.pending.contains(&page) {
            body = body.child(t!("info.loading").into_owned());
        }
        if let Some(result) = d.data.get(page) {
            match result {
                Err(error) => {
                    body = body
                        .child(div().text_color(theme::danger()).child(error.clone()))
                        .child(
                            Button::new("device-retry", t!("rights.retry"))
                                .key_stop()
                                .on_click(cx.listener(move |v, _, _, cx| v.load_device(page, cx))),
                        );
                }
                Ok(fields) if fields.is_empty() => {
                    body = body.child(t!("device.no_data").into_owned());
                }
                Ok(fields) => {
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .p(theme::s_16())
                        .gap(theme::s_8())
                        .bg(theme::card())
                        .rounded(theme::r_8());
                    for field in fields {
                        let label = if field.label.starts_with("props.")
                            || field.label.starts_with("device.")
                            || matches!(
                                field.label.as_str(),
                                "time.date" | "col.name"
                            ) {
                            t!(&field.label).into_owned()
                        } else {
                            field.label.clone()
                        };
                        let value = if field.label == "props.capacity" {
                            field
                                .value
                                .parse()
                                .map(arke_core::format::format_size)
                                .unwrap_or_else(|_| field.value.clone())
                        } else {
                            field.value.clone()
                        };
                        card = card.child(
                            div()
                                .flex()
                                .gap(theme::s_16())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(theme::text_muted())
                                        .child(label),
                                )
                                .child(div().flex_1().min_w_0().child(value)),
                        );
                    }
                    body = body.child(card);
                }
            }
        }
        Some(body.into_any_element())
    }
}
