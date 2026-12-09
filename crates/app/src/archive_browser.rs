//! Read-only archive navigation. The directory index is built once on a worker;
//! moving between directories only switches the slice drawn by the virtual list.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_core::archive::{self, ArchiveKind, ArchiveListing};
use arke_core::filetype::{FileKind, kind_for_extension};
use arke_core::format::format_size;
use gpui::{
    App, Bounds, Context, Render, TitlebarOptions, UniformListScrollHandle, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size, uniform_list,
};
use rust_i18n::t;

use crate::{components::Button, explorer::kind_icon, shell::Shell, theme};

pub(crate) fn kind(path: &Path) -> Option<ArchiveKind> {
    archive::archive_kind(&path.file_name()?.to_string_lossy())
}

struct Row {
    name: gpui::SharedString,
    folder: Option<usize>,
    size: u64,
}

#[derive(Default)]
struct Folder {
    name: gpui::SharedString,
    rows: Vec<Row>,
    parent: usize,
}

struct Index {
    folders: Vec<Folder>,
    partial: bool,
}

impl Index {
    fn build(listing: ArchiveListing) -> Self {
        let partial =
            !listing.complete || listing.files.saturating_add(listing.dirs) > listing.items.len();
        let mut folders = vec![Folder::default()];
        let mut children = HashMap::<usize, HashMap<gpui::SharedString, usize>>::new();
        for entry in listing.items {
            let mut parent = 0;
            let mut parts = entry
                .path
                .split('/')
                .filter(|s| !s.is_empty() && *s != ".")
                .peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() && !entry.is_dir {
                    folders[parent].rows.push(Row {
                        name: part.into(),
                        folder: None,
                        size: entry.size,
                    });
                    break;
                }
                let siblings = children.entry(parent).or_default();
                if let Some(&next) = siblings.get(part) {
                    parent = next;
                    continue;
                }
                let next = folders.len();
                let name: gpui::SharedString = part.into();
                siblings.insert(name.clone(), next);
                folders[parent].rows.push(Row {
                    name: name.clone(),
                    folder: Some(next),
                    size: 0,
                });
                folders.push(Folder {
                    name,
                    parent,
                    rows: Vec::new(),
                });
                parent = next;
            }
        }
        for folder in &mut folders {
            folder.rows.sort_unstable_by(|a, b| {
                b.folder
                    .is_some()
                    .cmp(&a.folder.is_some())
                    .then_with(|| arke_core::sort::natural_cmp(&a.name, &b.name))
            });
        }
        Self { folders, partial }
    }
}

struct Browser {
    title: String,
    location: gpui::SharedString,
    listing: Option<Result<Index, String>>,
    folder: usize,
    scroll: UniformListScrollHandle,
}

pub(crate) fn open(
    path: &Path,
    fs: &Arc<dyn arke_core::Fs>,
    shell: &Arc<dyn Shell>,
    cx: &mut App,
) -> bool {
    let Some(kind) = kind(path) else { return false };
    let title = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let path = path.to_owned();
    let fs = fs.clone();
    let shell = shell.clone();
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.clone().into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(720.), px(500.)),
            cx,
        ))),
        ..Default::default()
    };
    if let Err(e) = cx.open_window(options, move |_, cx| {
        cx.new(|cx: &mut Context<Browser>| {
            let task = cx
                .background_executor()
                .spawn(async move { read(path, kind, fs, shell).map(Index::build) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.listing = Some(result);
                    cx.notify();
                });
            })
            .detach();
            Browser {
                location: title.clone().into(),
                title,
                listing: None,
                folder: 0,
                scroll: UniformListScrollHandle::new(),
            }
        })
    }) {
        log::error!("cannot open archive window: {e}");
    }
    true
}

fn read(
    path: PathBuf,
    kind: ArchiveKind,
    fs: Arc<dyn arke_core::Fs>,
    shell: Arc<dyn Shell>,
) -> Result<ArchiveListing, String> {
    const MAX_ENTRIES: usize = 1_000_000;
    let decode = |raw: &[u8]| shell.decode_ansi(raw);
    if arke_core::remote::is_remote(&path) {
        let reader = fs.open(&path).map_err(|e| e.to_string())?;
        archive::list(kind, reader, MAX_ENTRIES, &decode)
    } else {
        archive::browse_path(kind, &path, MAX_ENTRIES, &decode)
    }
    .map_err(|e| e.to_string())
}

impl Browser {
    fn enter(&mut self, folder: usize, cx: &mut Context<Self>) {
        let Some(Ok(index)) = &self.listing else {
            return;
        };
        let mut components = Vec::new();
        let mut ancestor = folder;
        while ancestor != 0 {
            let item = &index.folders[ancestor];
            components.push(item.name.as_str());
            ancestor = item.parent;
        }
        let mut path = self.title.clone();
        for part in components.into_iter().rev() {
            path.push('/');
            path.push_str(part);
        }
        self.location = path.into();
        self.folder = folder;
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .p(theme::s_12())
            .gap(theme::s_8())
            .bg(theme::paper())
            .text_color(theme::text());
        let index = match self.listing.as_ref() {
            None => return root.child(t!("info.loading").into_owned()),
            Some(Err(message)) => return root.child(message.clone()),
            Some(Ok(index)) => index,
        };
        let folder = &index.folders[self.folder];
        let parent = folder.parent;
        root = root.child(
            div()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .child(
                    Button::new("archive-up", t!("cmd.go_up").into_owned())
                        .disabled(self.folder == 0)
                        .on_click(cx.listener(move |this, _, _, cx| this.enter(parent, cx))),
                )
                .child(div().truncate().child(self.location.clone())),
        );
        if index.partial {
            root = root.child(t!("preview.archive_partial").into_owned());
        }
        if folder.rows.is_empty() {
            return root.child(t!("list.empty").into_owned());
        }
        root.child(
            uniform_list(
                "archive-entries",
                folder.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let Some(Ok(index)) = &this.listing else {
                        return Vec::new();
                    };
                    range
                        .map(|ix| {
                            let row = &index.folders[this.folder].rows[ix];
                            let kind = if row.folder.is_some() {
                                FileKind::Folder
                            } else {
                                kind_for_extension(
                                    &Path::new(row.name.as_ref())
                                        .extension()
                                        .and_then(|e| e.to_str())
                                        .unwrap_or("")
                                        .to_ascii_lowercase(),
                                )
                            };
                            div()
                                .id(("archive-entry", ix))
                                .h(theme::s_32())
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .child(kind_icon(kind, theme::icon()))
                                .child(div().flex_1().truncate().child(row.name.clone()))
                                .when(row.folder.is_none(), |d| d.child(format_size(row.size)))
                                .when_some(row.folder, |d, id| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(theme::selection()))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| this.enter(id, cx)),
                                        )
                                })
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arke_core::archive::ArchiveItem;

    #[test]
    fn index_preserves_implicit_directories_and_natural_order() {
        let listing = ArchiveListing {
            items: [
                ("src/lib/a.rs", false),
                ("src", true),
                ("empty", true),
                ("src/file10", false),
                ("src/file2", false),
            ]
            .map(|(name, is_dir)| ArchiveItem {
                path: name.into(),
                size: 12,
                is_dir,
            })
            .to_vec(),
            files: 3,
            dirs: 2,
            complete: true,
            size: 36,
        };
        let index = Index::build(listing);
        assert!(!index.partial);
        let root = &index.folders[0];
        assert_eq!(root.rows.len(), 2);
        let src = root.rows[1].folder.unwrap();
        let rows = &index.folders[src].rows;
        assert_eq!(
            rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            ["lib", "file2", "file10"]
        );
        assert_eq!(index.folders[rows[0].folder.unwrap()].parent, src);
        assert_eq!(rows[1].size, 12);
    }
}
