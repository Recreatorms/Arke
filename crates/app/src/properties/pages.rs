//! Stable Arke tabs for folder and drive properties.
#[cfg(windows)]
use crate::platform::windows::property_host::{Event, Host};
use std::path::{Component, Prefix};

use gpui::{AnyElement, Context, KeyDownEvent, Window, div, prelude::*};
use rust_i18n::t;

#[cfg(windows)]
use super::Msg;
use super::{Properties, cards::button};
use crate::{a11y::A11yExt as _, keynav::KeyStop as _, theme};

#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum PropertyPage {
    General,
    Tools,
    Hardware,
    Sharing,
    Security,
    Versions,
    Quota,
    Customize,
    Details,
    Signatures,
}

impl PropertyPage {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::General => "props.general",
            Self::Tools => "props.tools",
            Self::Hardware => "props.hardware",
            Self::Sharing => "props.sharing",
            Self::Security => "props.security",
            Self::Versions => "props.versions",
            Self::Quota => "props.quota",
            Self::Signatures => "props.signatures",
            Self::Details => "props.details",
            Self::Customize => "props.customize",
        }
    }
}

impl Properties {
    pub(super) fn reset_sheet(&mut self) {
        #[cfg(windows)]
        {
            self.device = None;
            self.sheet = None;
            self.page_data.clear();
            self.access_editor = None;
            self.opened_advanced_security = false;
            self.access_epoch = self.access_epoch.wrapping_add(1);
        }
        self.sheet_dirty = false;
        self.shell_pages.clear();
        self.sheet_errors.clear();
    }

    #[cfg(windows)]
    pub(super) fn prepare_sheet(&mut self, window: &Window) {
        if self.sheet.is_none()
            && let Some(owner) = crate::shell::window_ref(window)
        {
            let path = self.targets[0].0.clone();
            let tx = self.tx.clone();
            self.sheet = Some(Host::new(
                owner,
                path.clone(),
                if self.is_drive() {
                    "drive"
                } else if self.targets[0].1 {
                    "folder"
                } else {
                    "file"
                },
                move |event| {
                    let _ = tx.send(Msg::Sheet(path.clone(), event));
                },
            ));
        }
        if let Some(sheet) = &self.sheet {
            if sheet.sync_language() {
                self.page_data.clear();
            }
            sheet.select(
                ((self.page == PropertyPage::General && self.is_local_volume(&self.targets[0].0))
                    || !matches!(
                        self.page,
                        PropertyPage::General | PropertyPage::Security | PropertyPage::Sharing
                    ))
                .then_some(self.page),
            );
        }
    }

    #[cfg(windows)]
    pub(super) fn sheet_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::ShellPages(pages) => self.shell_pages = pages,
            Event::ActionDone if self.opened_advanced_security => {
                self.opened_advanced_security = false;
                if self.page == PropertyPage::Security {
                    self.load_access(None, cx);
                }
            }
            Event::ActionDone => {}
            Event::Content(page, sections) => {
                self.page_data.insert(page, sections);
                self.sheet_errors.remove(&Some(page));
            }
            Event::Failed(page, error) => {
                log::warn!("Properties {page:?}: {error}");
                if self.opened_advanced_security {
                    self.opened_advanced_security = false;
                    self.native_error = Some(error);
                }
                self.sheet_errors
                    .insert(page, t!("props.page_error").into_owned());
            }
            Event::Dirty(dirty) => self.sheet_dirty = dirty,
            Event::Applied(ok) => {
                self.native_error = (!ok).then(|| t!("props.apply_failed").into_owned())
            }
        }
    }

    pub(super) fn apply_sheet(&self) {
        #[cfg(windows)]
        if let Some(sheet) = &self.sheet {
            sheet.apply();
        }
    }

    pub(super) fn detail_page(&self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(windows)]
        if self.page == PropertyPage::Hardware
            && let Some(view) = self.device_view(cx)
        {
            return view;
        }
        let panel = div()
            .id("props-details")
            .a11y(gpui::Role::TabPanel, t!(self.page.key()));
        let error = self
            .sheet_errors
            .get(&Some(self.page))
            .or_else(|| self.sheet_errors.get(&None));
        #[cfg(windows)]
        if error.is_none() && self.sheet.is_some() {
            if let Some(data) = self.page_data.get(&self.page) {
                return panel
                    .w_full()
                    .flex()
                    .when(
                        self.columns.get() == 1
                            || !matches!(
                                self.page,
                                PropertyPage::Hardware
                                    | PropertyPage::Security
                                    | PropertyPage::Details
                            ),
                        |d| d.flex_col(),
                    )
                    .gap(theme::s_12())
                    .children(data.iter().enumerate().map(|(i, section)| {
                        div().min_w_0().flex_1().child(self.section(i, section, cx))
                    }))
                    .into_any_element();
            }
            return panel
                .text_color(theme::text_muted())
                .child(t!("info.loading").into_owned())
                .into_any_element();
        }
        panel
            .flex()
            .flex_col()
            .items_start()
            .gap(theme::s_12())
            .children(error.cloned())
            .child(button(
                "props-page-open",
                t!("props.in_windows", page = t!(self.page.key())),
                cx.listener(|this, _, window, _| this.windows_properties(window)),
            ))
            .into_any_element()
    }

    pub(super) fn wsl_access(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut components = self.targets[0].0.components();
        let distro = match components.next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) => {
                    share.to_string_lossy().into_owned()
                }
                _ => String::new(),
            },
            _ => String::new(),
        };
        let linux = components
            .filter_map(|c| match c {
                Component::Normal(name) => Some(name.to_string_lossy()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        div()
            .id("props-wsl-access")
            .a11y(gpui::Role::TabPanel, t!("props.sharing"))
            .flex()
            .flex_col()
            .items_start()
            .gap(theme::s_8())
            .p(theme::s_16())
            .rounded(theme::r_8())
            .border_1()
            .border_color(theme::line())
            .bg(theme::card())
            .child(
                div()
                    .font_weight(theme::FW_STRONG)
                    .id("wsl-distribution")
                    .a11y(gpui::Role::Label, format!("WSL · {distro}"))
                    .child(format!("WSL · {distro}")),
            )
            .child(div().text_color(theme::text_muted()).child("Linux"))
            .child(
                div()
                    .id("wsl-linux-path")
                    .a11y(gpui::Role::Label, format!("/{linux}"))
                    .child(format!("/{linux}")),
            )
            .child(div().text_color(theme::text_muted()).child("Windows"))
            .child(
                div()
                    .id("wsl-windows-path")
                    .a11y(gpui::Role::Label, self.targets[0].0.display().to_string())
                    .child(self.targets[0].0.display().to_string()),
            )
            .child(button(
                "wsl-copy-path",
                t!("menu.copy_path"),
                cx.listener(|this, _, _, _| this.copy_path()),
            ))
            .into_any_element()
    }

    pub(super) fn pages(&self) -> Vec<PropertyPage> {
        use PropertyPage::*;
        let [(path, directory)] = self.targets.as_slice() else {
            return vec![];
        };
        if self.loaded.is_none() || arke_core::remote::is_remote(path) {
            return vec![];
        }
        if arke_core::net::is_wsl(path) {
            let mut pages = vec![General, Details];
            if *directory {
                pages.push(Sharing);
            }
            pages.extend(&self.shell_pages);
            return pages;
        }
        if !directory {
            let mut pages = vec![General, Details];
            if self.shell_pages.contains(&Signatures) {
                pages.push(Signatures);
            }
            pages.extend([Security, Versions]);
            return pages;
        }
        if self.is_local_volume(path) {
            let mut pages = vec![General, Tools, Hardware, Sharing, Security, Versions, Quota];
            if self.shell_pages.contains(&Customize) {
                pages.push(Customize);
            }
            pages
        } else if self.is_drive() {
            vec![General, Sharing, Security, Versions]
        } else {
            vec![General, Sharing, Security, Versions, Customize]
        }
    }

    pub(super) fn is_local_volume(&self, path: &std::path::Path) -> bool {
        self.is_drive()
            && matches!(path.components().next(),
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && !self.loaded.iter().flat_map(|l| &l.places).any(|p| {
                arke_core::path::same(&p.path, path)
                    && matches!(p.kind, crate::shell::PlaceKind::Drive { remote: true, .. })
            })
    }

    fn select_page(&mut self, page: PropertyPage, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.access_editor.as_ref().is_some_and(|e| e.saving) {
            return;
        }
        #[cfg(windows)]
        {
            self.device = None;
        }
        self.template_cursor = None;
        self.page = page;
        #[cfg(windows)]
        if matches!(page, PropertyPage::Security | PropertyPage::Sharing)
            && !arke_core::net::is_wsl(&self.targets[0].0)
        {
            self.load_access(None, cx);
        }
        self.native_error = None;
        cx.notify();
    }

    pub(super) fn page_tabs(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pages = self.pages();
        let focused = self.page_focus.is_focused(window);
        let ring = focused && window.last_input_was_keyboard();
        div()
            .id("props-tabs")
            .a11y(gpui::Role::TabList, t!("menu.properties"))
            .track_focus(&self.page_focus)
            .key_stop_plain()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let pages = this.pages();
                let Some(index) = pages.iter().position(|p| *p == this.page) else {
                    return;
                };
                let next = match event.keystroke.key.as_str() {
                    "right" => (index + 1) % pages.len(),
                    "left" => (index + pages.len() - 1) % pages.len(),
                    "home" => 0,
                    "end" => pages.len() - 1,
                    _ => return,
                };
                this.select_page(pages[next], cx);
                cx.stop_propagation();
            }))
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(theme::s_2())
            .px(theme::s_12())
            .py(theme::s_6())
            .border_b_1()
            .border_color(theme::line())
            .children(pages.iter().copied().map(|page| {
                let active = self.page == page;
                let label = t!(page.key()).into_owned();
                div()
                    .id(page.key())
                    .debug_selector(move || page.key().to_owned())
                    .a11y(gpui::Role::Tab, label.clone())
                    .aria_selected(active)
                    .when(
                        active && focused,
                        gpui::StatefulInteractiveElement::aria_active_descendant,
                    )
                    .flex_none()
                    .h(theme::h_ctl())
                    .px(theme::s_8())
                    .flex()
                    .items_center()
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .text_size(theme::fs_13())
                    .when(active, |d| d.bg(theme::selection()))
                    .when(active && ring, |d| d.shadow(theme::focus_ring()))
                    .when(!active, |d| {
                        d.text_color(theme::text_muted())
                            .hover(|s| s.bg(theme::wash()))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.page_focus, cx);
                        this.select_page(page, cx);
                    }))
            }))
            .into_any_element()
    }
}

#[cfg(all(test, windows))]
#[path = "page_display_test.rs"]
mod display_test;
