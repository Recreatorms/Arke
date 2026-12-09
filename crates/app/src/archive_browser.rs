//! Read-only archive navigation. The directory index is built once on a worker;
//! moving between directories only switches the slice drawn by the virtual list.
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::archive::{self, ArchiveKind, ArchiveListing};
use arke_core::filetype::{FileKind, kind_for_extension};
use arke_core::format::format_size;
use gpui::{
    Context, Entity, FocusHandle, Render, UniformListScrollHandle, WeakEntity, Window, div,
    prelude::*, uniform_list,
};
use rust_i18n::t;

use crate::{components::Button, explorer::kind_icon, shell::Shell, theme};

pub(crate) fn kind(path: &Path) -> Option<ArchiveKind> {
    archive::archive_kind(&path.file_name()?.to_string_lossy())
}

pub(crate) fn zip_output_budget(shell: &dyn Shell, folder: &Path, temporary: bool) -> u64 {
    let ceiling = if temporary { 2 << 30 } else { u64::MAX };
    shell
        .disk_spaces(&[folder.to_owned()])
        .first()
        .map_or(ceiling, |(_, (free, total))| {
            ceiling.min(free.saturating_sub((total / 100).min(256 << 20)))
        })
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
    fn build(listing: ArchiveListing, cancel: &AtomicBool) -> Result<Self, String> {
        let partial =
            !listing.complete || listing.files.saturating_add(listing.dirs) > listing.items.len();
        let mut folders = vec![Folder::default()];
        let mut children = HashMap::<usize, HashMap<gpui::SharedString, usize>>::new();
        for entry in listing.items {
            if cancel.load(Ordering::Relaxed) {
                return Err(archive::ArchiveError::Cancelled.to_string());
            }
            if entry.path.starts_with('/') || entry.path.split('/').any(|p| p == "..") {
                continue;
            }
            if entry.path.bytes().filter(|&b| b == b'/').count() > 64 || folders.len() > 500_000 {
                return Err(archive::ArchiveError::ArchiveLimit.to_string());
            }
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
            if cancel.load(Ordering::Relaxed) {
                return Err(archive::ArchiveError::Cancelled.to_string());
            }
            folder.rows.sort_unstable_by(|a, b| {
                b.folder
                    .is_some()
                    .cmp(&a.folder.is_some())
                    .then_with(|| arke_core::sort::natural_cmp(&a.name, &b.name))
            });
        }
        Ok(Self { folders, partial })
    }
}

mod members;
use members::{Action, Materialized};

pub(crate) struct Browser {
    path: PathBuf,
    kind: ArchiveKind,
    fs: Arc<dyn arke_core::Fs>,
    shell: Arc<dyn Shell>,
    owner: WeakEntity<crate::explorer::Explorer>,
    focus: FocusHandle,
    listing: Option<Result<Index, String>>,
    folder: usize,
    directory: String,
    selection: BTreeSet<usize>,
    anchor: usize,
    cursor: usize,
    cancel: Arc<AtomicBool>,
    operation: Option<Arc<AtomicBool>>,
    status: String,
    scroll: UniformListScrollHandle,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(cancel) = &self.operation {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Browser {
    pub(crate) fn open(
        path: PathBuf,
        kind: ArchiveKind,
        fs: Arc<dyn arke_core::Fs>,
        shell: Arc<dyn Shell>,
        focus: FocusHandle,
        cx: &mut Context<crate::explorer::Explorer>,
    ) -> Entity<Self> {
        let owner = cx.weak_entity();
        cx.new(|cx: &mut Context<Self>| {
            let cancel = Arc::new(AtomicBool::new(false));
            let (source, reader, decoder, stop) =
                (path.clone(), fs.clone(), shell.clone(), cancel.clone());
            let task = cx.background_executor().spawn(async move {
                let decode = |raw: &[u8]| decoder.decode_ansi(raw);
                let result = if arke_core::remote::is_remote(&source) {
                    let stream = reader.open(&source).map_err(|e| e.to_string())?;
                    archive::list_cancellable(kind, stream, 250_000, &decode, &stop)
                } else {
                    archive::browse_path_cancellable(kind, &source, 250_000, &decode, &stop)
                };
                Index::build(result.map_err(|e| e.to_string())?, &stop)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.listing = Some(result);
                    cx.notify();
                });
            })
            .detach();
            Self {
                path,
                kind,
                fs,
                shell,
                owner,
                focus,
                listing: None,
                folder: 0,
                directory: String::new(),
                selection: BTreeSet::new(),
                cursor: 0,
                anchor: 0,
                cancel,
                operation: None,
                status: String::new(),
                scroll: UniformListScrollHandle::new(),
            }
        })
    }

    fn rows(&self) -> &[Row] {
        self.listing
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(&[], |index| &index.folders[self.folder].rows)
    }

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
        components.reverse();
        self.directory = components.join("/");
        self.folder = folder;
        self.selection.clear();
        self.anchor = 0;
        self.cursor = 0;
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    pub(crate) fn ascend(&mut self, cx: &mut Context<Self>) -> bool {
        if self.folder == 0 {
            return false;
        }
        if let Some(Ok(index)) = &self.listing {
            self.enter(index.folders[self.folder].parent, cx);
        }
        true
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if !self.ascend(cx) {
            let _ = self.owner.update(cx, |view, cx| {
                view.archive_view = None;
                cx.notify();
            });
        }
    }

    fn select(&mut self, ix: usize, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        if ix >= self.rows().len() {
            return;
        }
        if modifiers.shift {
            if !modifiers.control {
                self.selection.clear();
            }
            self.selection
                .extend(ix.min(self.anchor)..=ix.max(self.anchor));
        } else {
            if !modifiers.control {
                self.selection.clear();
            }
            if !self.selection.insert(ix) {
                self.selection.remove(&ix);
            }
            self.anchor = ix;
        }
        self.cursor = ix;
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if self.selection.len() != 1 {
            return;
        }
        let ix = *self.selection.first().unwrap();
        if let Some(folder) = self.rows()[ix].folder {
            self.enter(folder, cx);
        } else {
            self.perform(Action::Open, cx);
        }
    }

    fn perform(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.operation.is_some() || self.selection.is_empty() {
            return;
        }
        let names = self
            .selection
            .iter()
            .map(|&ix| {
                let row = &self.rows()[ix];
                (row.name.to_string(), row.folder.is_some())
            })
            .collect::<Vec<_>>();
        let selection = archive::ArchiveSelection::new(self.directory.clone(), names);
        let picker = matches!(action, Action::Extract).then(|| {
            cx.prompt_for_paths(gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(t!("op.extract").into_owned().into()),
            })
        });
        let cancel = Arc::new(AtomicBool::new(false));
        self.operation = Some(cancel.clone());
        self.status.clear();
        cx.notify();
        let (path, kind, fs, shell) = (
            self.path.clone(),
            self.kind,
            self.fs.clone(),
            self.shell.clone(),
        );
        let retained = cx.default_global::<members::Retained>().0.clone();
        cx.spawn(async move |this, cx| {
            let result: Result<Option<Materialized>, String> = async {
                let dest = if let Some(picker) = picker {
                    let paths = picker
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                    let Some(dest) = paths.and_then(|v| v.into_iter().next()) else {
                        return Ok(None);
                    };
                    Some(dest)
                } else {
                    None
                };
                let (tx, rx) = flume::bounded(1);
                crate::explorer::spawn_thread("archive-member", move || {
                    let result = members::run(
                        &path,
                        kind,
                        fs.as_ref(),
                        shell.as_ref(),
                        selection,
                        action,
                        dest,
                        &cancel,
                        &retained,
                    );
                    let _ = tx.send(result);
                });
                rx.recv_async().await.map_err(|e| e.to_string())?.map(Some)
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.operation = None;
                match result {
                    Ok(Some(Materialized::Nested(path))) => {
                        let _ = this.owner.update(cx, |_, cx| {
                            cx.emit(crate::explorer::ExplorerEvent::OpenInNewTab {
                                path,
                                activate: true,
                            })
                        });
                    }
                    Ok(Some(Materialized::Message(message))) | Err(message) => {
                        this.status = message
                    }
                    Ok(None) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn key(&mut self, e: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        match key {
            "backspace" | "left" if key == "backspace" || m.alt => self.back(cx),
            "escape" if self.operation.is_some() => self
                .operation
                .as_ref()
                .unwrap()
                .store(true, Ordering::Relaxed),
            "escape" => self.back(cx),
            "enter" => self.open_selected(cx),
            "c" if m.control => self.perform(Action::Copy, cx),
            "a" if m.control => {
                self.selection = (0..self.rows().len()).collect();
                cx.notify();
            }
            "up" | "down" if !self.rows().is_empty() => {
                let ix = if self.selection.is_empty() {
                    0
                } else if key == "up" {
                    self.cursor.saturating_sub(1)
                } else {
                    (self.cursor + 1).min(self.rows().len() - 1)
                };
                self.select(ix, m, cx);
                self.scroll
                    .scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.operation.is_some();
        let empty = self.selection.is_empty();
        let location = if self.directory.is_empty() {
            self.path.display().to_string()
        } else {
            format!("{} / {}", self.path.display(), self.directory)
        };
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(theme::s_8())
            .child(
                Button::new("archive-back", t!("cmd.go_back").into_owned())
                    .on_click(cx.listener(|b, _, _, cx| b.back(cx))),
            )
            .child(div().flex_1().min_w_0().truncate().child(location));
        if self.listing.as_ref().is_some_and(Result::is_ok) {
            bar = bar
                .child(
                    Button::new("archive-open", t!("menu.open").into_owned())
                        .disabled(busy || self.selection.len() != 1)
                        .on_click(cx.listener(|b, _, _, cx| b.open_selected(cx))),
                )
                .child(
                    Button::new("archive-copy", t!("menu.copy").into_owned())
                        .disabled(busy || empty)
                        .on_click(cx.listener(|b, _, _, cx| b.perform(Action::Copy, cx))),
                )
                .child(
                    Button::new("archive-extract", t!("op.extract").into_owned())
                        .disabled(busy || empty)
                        .on_click(cx.listener(|b, _, _, cx| b.perform(Action::Extract, cx))),
                );
        }
        if busy {
            bar = bar.child(
                Button::new("archive-cancel", t!("confirm.cancel").into_owned()).on_click(
                    cx.listener(|b, _, _, _| {
                        if let Some(cancel) = &b.operation {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }),
                ),
            );
        }
        let mut root = div()
            .id("archive-browser")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                gpui::MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|b, _, _, cx| {
                    cx.stop_propagation();
                    b.back(cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .p(theme::s_12())
            .gap(theme::s_8())
            .bg(theme::paper())
            .text_color(theme::text())
            .child(bar);
        if !self.status.is_empty() {
            root = root.child(self.status.clone());
        }
        match &self.listing {
            None => return root.child(t!("info.loading").into_owned()),
            Some(Err(e)) => return root.child(e.clone()),
            Some(Ok(i)) if i.partial => {
                root = root.child(t!("preview.archive_partial").into_owned())
            }
            _ => {}
        }
        if self.rows().is_empty() {
            return root.child(t!("list.empty").into_owned());
        }
        root.child(
            uniform_list(
                "archive-entries",
                self.rows().len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|ix| {
                            let row = &this.rows()[ix];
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
                                .rounded(theme::r_4())
                                .px(theme::s_8())
                                .when(this.selection.contains(&ix), |d| d.bg(theme::selection()))
                                .hover(|s| s.bg(theme::wash_strong()))
                                .child(kind_icon(kind, theme::icon()))
                                .child(div().flex_1().truncate().child(row.name.clone()))
                                .when(row.folder.is_none(), |d| d.child(format_size(row.size)))
                                .on_click(cx.listener(move |b, e: &gpui::ClickEvent, w, cx| {
                                    w.focus(&b.focus, cx);
                                    b.select(ix, e.modifiers(), cx);
                                    if !e.modifiers().control
                                        && !e.modifiers().shift
                                        && (e.click_count() == 2
                                            || crate::prefs::single_click() && e.click_count() == 1)
                                    {
                                        b.open_selected(cx);
                                    }
                                }))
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
        let index = Index::build(listing, &AtomicBool::new(false)).unwrap();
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
