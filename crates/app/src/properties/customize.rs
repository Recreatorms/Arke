//! Folder appearance is selected in Arke. Only the final choice goes to the shell.
use super::{CONTEXT, NextControl, PrevControl, Properties, cards::button};
use crate::{
    a11y::A11yExt as _,
    components::Button,
    keynav::KeyStop as _,
    theme::{self, UiFont as _},
};
use gpui::{Context, Div, RenderImage, Window, div, img, prelude::*, px};
use rust_i18n::t;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use windows::{
    Win32::UI::Shell::*,
    core::{PCWSTR, PWSTR},
};

const PAGE: usize = 48;
type Preview = (i32, Arc<RenderImage>);

pub(super) struct Gallery {
    file: PathBuf,
    page: usize,
    count: usize,
    images: Vec<Preview>,
    selected: Option<i32>,
    ready: bool,
}
#[cfg(test)]
impl Gallery {
    pub(super) fn preview_available(&self) -> bool {
        self.ready && !self.images.is_empty()
    }
}
pub(super) enum Setting {
    Icon(Option<(PathBuf, i32)>),
    Picture(Option<PathBuf>),
}

fn store(folder: &Path, setting: &Setting) -> windows::core::Result<()> {
    let path = arke_core::wide(folder);
    let mut value = match setting {
        Setting::Icon(Some((file, _))) | Setting::Picture(Some(file)) => arke_core::wide(file),
        _ => vec![0],
    };
    let mut settings = SHFOLDERCUSTOMSETTINGS {
        dwSize: size_of::<SHFOLDERCUSTOMSETTINGS>() as u32,
        ..Default::default()
    };
    match setting {
        Setting::Icon(icon) => {
            settings.dwMask = FCSM_ICONFILE;
            settings.pszIconFile = PWSTR(value.as_mut_ptr());
            settings.iIconIndex = icon.as_ref().map_or(0, |(_, n)| *n);
        }
        Setting::Picture(_) => {
            settings.dwMask = FCSM_LOGO;
            settings.pszLogo = PWSTR(value.as_mut_ptr());
        }
    }
    // Buffers live through the synchronous call. The mask limits the write to one setting.
    unsafe {
        SHGetSetFolderCustomSettings(&mut settings, PCWSTR(path.as_ptr()), FCS_FORCEWRITE)?;
        if let Setting::Picture(picture) = setting {
            // Explorer's Customize page reads the thumbnail from [ViewState].
            // The folder-settings API above also prepares the Unicode INI and its attributes.
            let ini = arke_core::wide(&folder.join("desktop.ini"));
            windows::Win32::System::WindowsProgramming::WritePrivateProfileStringW(
                windows::core::w!("ViewState"),
                windows::core::w!("Logo"),
                picture
                    .as_ref()
                    .map_or(PCWSTR::null(), |_| PCWSTR(value.as_ptr())),
                PCWSTR(ini.as_ptr()),
            )?;
        }
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            Some(path.as_ptr().cast()),
            None,
        );
    }
    Ok(())
}

impl Properties {
    pub(super) fn open_icons(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.load_icons(
            PathBuf::from(self.services.shell.expand_env("%SystemRoot%"))
                .join("System32")
                .join("imageres.dll"),
            0,
            cx,
        );
    }
    fn load_icons(&mut self, file: PathBuf, page: usize, cx: &mut Context<Self>) {
        let shell = self.services.shell.clone();
        self.gallery = Some(Gallery {
            file: file.clone(),
            page,
            count: 0,
            images: vec![],
            selected: None,
            ready: false,
        });
        self.native_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let source = file.clone();
            let (count, images) = cx
                .background_executor()
                .spawn(async move {
                    let path = arke_core::wide(&source);
                    // A count-only query does not create HICON handles.
                    let count = unsafe { ExtractIconExW(PCWSTR(path.as_ptr()), -1, None, None, 0) };
                    let count = if count == u32::MAX { 0 } else { count as usize };
                    let start = page * PAGE;
                    let images = (start..count.min(start + PAGE))
                        .filter_map(|n| {
                            let image = shell
                                .icon_resource(&source, n as i32, 48)
                                .and_then(crate::media::to_render_image)?;
                            Some((n as i32, image))
                        })
                        .collect();
                    (count, images)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(g) = v
                    .gallery
                    .as_mut()
                    .filter(|g| g.file == file && g.page == page)
                {
                    g.images = images;
                    g.count = count;
                    g.ready = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn browse_custom_file(
        &mut self,
        icons: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.targets[0].0.clone();
        let filter = if icons {
            format!("{} (*.ico; *.dll; *.exe; *.icl)", t!("props.folder_icon"))
        } else {
            "Images (*.jpg; *.jpeg; *.png; *.bmp; *.gif; *.webp)".into()
        };
        let Some(rx) = crate::file_dialogs::choose_file(&self.services, start, filter, window, cx)
        else {
            self.native_error = Some(t!("props.page_error").into_owned());
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(file) = rx.recv_async().await {
                let _ = this.update(cx, |v, cx| {
                    if icons {
                        v.load_icons(file, 0, cx);
                    } else {
                        v.save_custom(Setting::Picture(Some(file)), cx);
                    }
                });
            }
        })
        .detach();
    }
    pub(super) fn save_custom(&mut self, setting: Setting, cx: &mut Context<Self>) {
        if self.saving_appearance {
            return;
        }
        self.saving_appearance = true;
        let folder = self.targets[0].0.clone();
        let shell = self.services.shell.clone();
        cx.spawn(async move |this, cx| {
            let path = folder.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    store(&path, &setting)
                        .map(|()| match setting {
                            Setting::Icon(icon) => Some(
                                icon.and_then(|(file, index)| {
                                    shell.icon_resource(&file, index, 64)
                                })
                                .and_then(crate::media::to_render_image),
                            ),
                            Setting::Picture(_) => None,
                        })
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.saving_appearance = false;
                if v.targets[0].0 != folder {
                    return;
                }
                match result {
                    Ok(image) => {
                        if let (Some(image), Some(loaded)) = (image, &mut v.loaded) {
                            loaded.icon = image;
                            loaded.picture = false;
                        }
                        v.gallery = None;
                        v.native_error = None;
                    }
                    Err(e) => v.native_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn icon_gallery(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let g = self.gallery.as_ref().unwrap();
        let file = g.file.clone();
        let page = g.page;
        let pages = g.count.div_ceil(PAGE);
        let selected = g.selected;
        let grid = div()
            .flex()
            .flex_wrap()
            .gap(theme::s_6())
            .children(g.images.iter().map(|(index, image)| {
                let n = *index;
                div()
                    .id(("folder-icon", n as usize))
                    .a11y(
                        gpui::Role::Button,
                        format!("{} {}", t!("props.folder_icon"), n + 1),
                    )
                    .key_stop()
                    .size(px(64.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .when(selected == Some(n), |d| d.bg(theme::selection()))
                    .hover(|s| s.bg(theme::wash()))
                    .child(img(image.clone()).size(px(44.)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(g) = &mut v.gallery {
                            g.selected = Some(n);
                            cx.notify();
                        }
                    }))
            }));
        let close = button(
            "icon-cancel",
            t!("confirm.cancel"),
            cx.listener(|v, _, w, cx| {
                v.gallery = None;
                w.focus(&v.focus, cx);
                cx.notify();
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .ui_font()
            .text_size(theme::fs_13())
            .text_color(theme::text())
            .bg(theme::frame())
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .id("folder-icon-gallery")
                    .debug_selector(|| "folder-icon-gallery".to_owned())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .on_action(cx.listener(Self::close))
                    .on_action(|_: &NextControl, w, cx| w.focus_next(cx))
                    .on_action(|_: &PrevControl, w, cx| w.focus_prev(cx))
                    .mx(theme::s_8())
                    .p(theme::s_16())
                    .gap(theme::s_12())
                    .rounded(theme::r_12())
                    .bg(theme::paper())
                    .child(
                        div()
                            .font_weight(theme::FW_STRONG)
                            .text_size(theme::fs_15())
                            .child(t!("props.choose_icon").into_owned()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                file.file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            )
                            .child(button(
                                "icon-browse",
                                t!("settings.browse"),
                                cx.listener(|v, _, w, cx| v.browse_custom_file(true, w, cx)),
                            )),
                    )
                    .child(
                        div()
                            .id("icon-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(grid)
                            .when(g.images.is_empty(), |d| {
                                d.child(
                                    t!(if g.ready {
                                        "props.no_entries"
                                    } else {
                                        "info.loading"
                                    })
                                    .into_owned(),
                                )
                            }),
                    )
                    .when(pages > 1, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .child(
                                    Button::new("icon-prev", "‹")
                                        .key_stop()
                                        .disabled(page == 0)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            if let Some(g) = &v.gallery {
                                                v.load_icons(
                                                    g.file.clone(),
                                                    g.page.saturating_sub(1),
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                                .child(format!("{} / {}", page + 1, pages))
                                .child(
                                    Button::new("icon-next", "›")
                                        .key_stop()
                                        .disabled(page + 1 >= pages)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            if let Some(g) = &v.gallery {
                                                v.load_icons(g.file.clone(), g.page + 1, cx);
                                            }
                                        })),
                                ),
                        )
                    })
                    .children(self.native_error.clone().map(crate::components::error_line))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(button(
                                "icon-default",
                                t!("props.defaults"),
                                cx.listener(|v, _, _, cx| v.save_custom(Setting::Icon(None), cx)),
                            ))
                            .child(
                                div().flex().gap(theme::s_8()).child(close).child(
                                    Button::new("icon-apply", t!("props.apply").into_owned())
                                        .key_stop()
                                        .disabled(selected.is_none() || self.saving_appearance)
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            if let Some(index) = selected {
                                                v.save_custom(
                                                    Setting::Icon(Some((file.clone(), index))),
                                                    cx,
                                                );
                                            }
                                        })),
                                ),
                            ),
                    ),
            )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_appearance_changes_only_selected_setting() {
        let temp = tempfile::tempdir().unwrap();
        let file = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("imageres.dll");
        let picture = temp.path().join("цвет.png");
        std::fs::write(&picture, []).unwrap();
        store(temp.path(), &Setting::Icon(Some((file.clone(), 7)))).unwrap();
        store(temp.path(), &Setting::Picture(Some(picture.clone()))).unwrap();
        let read = |mask| {
            let path = arke_core::wide(temp.path());
            let mut value = [0u16; 512];
            let mut s = SHFOLDERCUSTOMSETTINGS {
                dwSize: size_of::<SHFOLDERCUSTOMSETTINGS>() as u32,
                dwMask: mask,
                ..Default::default()
            };
            if mask == FCSM_LOGO {
                s.pszLogo = PWSTR(value.as_mut_ptr());
                s.cchLogo = 512;
            } else {
                s.pszIconFile = PWSTR(value.as_mut_ptr());
                s.cchIconFile = 512;
            }
            let _ =
                unsafe { SHGetSetFolderCustomSettings(&mut s, PCWSTR(path.as_ptr()), FCS_READ) };
            (
                String::from_utf16_lossy(&value[..value.iter().position(|v| *v == 0).unwrap()]),
                s.iIconIndex,
            )
        };
        assert_eq!(read(FCSM_ICONFILE).1, 7);
        assert!(read(FCSM_LOGO).0.ends_with("цвет.png"));
        let view_picture = || {
            let ini = arke_core::wide(temp.path().join("desktop.ini"));
            let mut value = [0u16; 512];
            let len = unsafe {
                windows::Win32::System::WindowsProgramming::GetPrivateProfileStringW(
                    windows::core::w!("ViewState"),
                    windows::core::w!("Logo"),
                    PCWSTR::null(),
                    Some(&mut value),
                    PCWSTR(ini.as_ptr()),
                )
            };
            String::from_utf16_lossy(&value[..len as usize])
        };
        assert_eq!(view_picture(), picture.to_string_lossy());
        store(temp.path(), &Setting::Icon(None)).unwrap();
        assert!(read(FCSM_ICONFILE).0.is_empty());
        assert!(read(FCSM_LOGO).0.ends_with("цвет.png"));
        store(temp.path(), &Setting::Picture(None)).unwrap();
        assert!(read(FCSM_LOGO).0.is_empty());
        assert!(view_picture().is_empty());
    }
}
