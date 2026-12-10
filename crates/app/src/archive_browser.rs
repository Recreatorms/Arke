//! Read-only archive locations, listed by the same directory service as ordinary folders.
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::archive::{self, ArchiveKind};
use arke_core::{Entry, EntryKind};
use gpui::Context;

use crate::explorer::{Explorer, ExplorerEvent, Services, spawn_thread};
use crate::op_center::OpCenter;
use crate::shell::{OpOutcome, Shell};
use rust_i18n::t;

mod members;
pub(crate) use members::Action;

// Windows forbids this component in physical paths. The original archive is always
// a separate path from its browsable root.
const COMPONENT: &str = "|arke-archive|";

pub(crate) fn kind(path: &Path) -> Option<ArchiveKind> {
    archive::archive_kind(&path.file_name()?.to_string_lossy())
}

pub(crate) fn root(path: &Path) -> PathBuf {
    path.join(COMPONENT)
}

/// Legacy shell registrations hand us a physical path as if it were a folder.
pub(crate) fn shell_target(path: &Path) -> Option<PathBuf> {
    (kind(path).is_some() && std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
        .then(|| root(path))
}

#[cfg(test)]
#[test]
#[allow(non_snake_case)]
fn TestShellTarget() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("archive.7z");
    let folder = temp.path().join("folder.zip");
    let missing = temp.path().join("missing.tar");
    std::fs::write(&file, []).unwrap();
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(shell_target(&file), Some(root(&file)));
    assert_eq!(shell_target(&folder), None);
    assert_eq!(shell_target(&missing), None);
    assert_eq!(shell_target(&root(&file)), None);
}

pub(crate) fn folder_target(path: PathBuf, is_dir: bool) -> Option<PathBuf> {
    if is_dir {
        Some(path)
    } else {
        (Location::parse(&path).is_none() && kind(&path).is_some()).then(|| root(&path))
    }
}

pub(crate) fn canonical(path: PathBuf) -> PathBuf {
    if Location::parse(&path).is_some() {
        path
    } else {
        arke_core::remote::canonical(path)
    }
}

pub(crate) fn parent(path: &Path) -> Option<PathBuf> {
    if let Some(location) = Location::parse(path) {
        if location.directory.as_os_str().is_empty() {
            return arke_core::path::parent(&location.archive);
        }
        return path.parent().map(Path::to_owned);
    }
    arke_core::path::parent(path)
}

pub(crate) struct Location {
    archive: PathBuf,
    directory: PathBuf,
    kind: ArchiveKind,
}

impl Location {
    pub(crate) fn parse(path: &Path) -> Option<Self> {
        let marker = path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == COMPONENT))?;
        let archive = marker.parent()?.to_owned();
        let kind = kind(&archive)?;
        let directory = path.strip_prefix(marker).ok()?.to_owned();
        if directory
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        Some(Self {
            archive,
            directory,
            kind,
        })
    }

    pub(crate) fn title(&self) -> String {
        self.directory
            .file_name()
            .or_else(|| self.archive.file_name())
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn crumbs(&self) -> Vec<(String, PathBuf)> {
        let mut crumbs = arke_core::path::breadcrumbs(&self.archive);
        let mut at = root(&self.archive);
        if let Some((_, last)) = crumbs.last_mut() {
            *last = at.clone();
        }
        for part in self.directory.iter() {
            at.push(part);
            crumbs.push((part.to_string_lossy().into_owned(), at.clone()));
        }
        crumbs
    }
}

type Index = HashMap<PathBuf, HashMap<Arc<str>, Entry>>;

#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<parking_lot::Mutex<Option<(PathBuf, Arc<Index>)>>>);

impl Cache {
    pub(crate) fn clear(&self) {
        *self.0.lock() = None;
    }

    pub(crate) fn list(
        &self,
        location: Location,
        services: &Services,
        cancel: &AtomicBool,
    ) -> io::Result<arke_core::fs::DirIter> {
        let cached = self
            .0
            .lock()
            .as_ref()
            .filter(|(path, _)| path == &location.archive)
            .map(|(_, i)| i.clone());
        let index = if let Some(index) = cached {
            index
        } else {
            let decode = |raw: &[u8]| services.shell.decode_ansi(raw);
            let listing = if arke_core::remote::is_remote(&location.archive) {
                archive::list_cancellable(
                    location.kind,
                    services.fs.open(&location.archive)?,
                    250_000,
                    &decode,
                    cancel,
                )
            } else {
                archive::browse_path_cancellable(
                    location.kind,
                    &location.archive,
                    250_000,
                    &decode,
                    cancel,
                )
            }
            .map_err(io::Error::other)?;
            let mut index = Index::new();
            index.entry(PathBuf::new()).or_default();
            for entry in listing.items {
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if entry.path.starts_with('/') {
                    continue;
                }
                let mut parts = entry
                    .path
                    .split('/')
                    .filter(|p| !p.is_empty() && *p != ".")
                    .peekable();
                if parts
                    .clone()
                    .any(|p| p == ".." || p == COMPONENT || p.contains(['\\', ':', '\0']))
                {
                    continue;
                }
                let mut folder = PathBuf::new();
                while let Some(part) = parts.next() {
                    let dir = parts.peek().is_some() || entry.is_dir;
                    let group = index.entry(folder.clone()).or_default();
                    if group.get(part).is_none_or(|old| !old.is_dir_like() && dir) {
                        let kind = if dir { EntryKind::Dir } else { EntryKind::File };
                        group.insert(
                            part.into(),
                            Entry::new(part, kind, if dir { 0 } else { entry.size }, None, 0),
                        );
                    }
                    if !dir {
                        break;
                    }
                    folder.push(part);
                    index.entry(folder.clone()).or_default();
                    if index.len() > 500_000 || folder.components().count() > 64 {
                        return Err(io::Error::other(archive::ArchiveError::ArchiveLimit));
                    }
                }
            }
            let index = Arc::new(index);
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            *self.0.lock() = Some((location.archive, index.clone()));
            index
        };
        let entries = index
            .get(&location.directory)
            .ok_or(io::ErrorKind::NotFound)?;
        let entries: Vec<_> = entries.values().cloned().collect();
        Ok(Box::new(entries.into_iter().map(Ok)))
    }
}

/// A selection frozen at the start of a drag. Extraction runs on a worker; the native
/// data object advertises CF_HDROP immediately and receives real paths when requested.
pub(crate) struct ArchiveDrag {
    answer: flume::Receiver<Result<members::Materialized, String>>,
    paths: std::sync::OnceLock<Result<Vec<PathBuf>, String>>,
    cancel: Arc<AtomicBool>,
    retained: Arc<parking_lot::Mutex<Vec<tempfile::TempDir>>>,
}

impl ArchiveDrag {
    pub(crate) fn start(
        targets: &[(PathBuf, bool)],
        services: Services,
        cx: &mut gpui::App,
    ) -> Option<Arc<Self>> {
        let (location, selection) = member_selection(targets)?;
        let retained = cx.default_global::<members::Retained>().0.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (send, answer) = flume::bounded(1);
        spawn_thread("archive-drag", move || {
            let result = members::run(
                &location.archive,
                location.kind,
                services.fs.as_ref(),
                services.shell.as_ref(),
                selection,
                Action::Drag,
                None,
                &stop,
                &parking_lot::Mutex::default(),
            );
            let _ = send.send(result);
        });
        Some(Arc::new(Self {
            answer,
            paths: std::sync::OnceLock::new(),
            cancel,
            retained,
        }))
    }

    pub(crate) fn paths(&self) -> Result<&[PathBuf], String> {
        self.paths
            .get_or_init(|| {
                let result = self
                    .answer
                    .recv_timeout(std::time::Duration::from_secs(120))
                    .map_err(|e| e.to_string())??;
                let members::Materialized::Staged(temp, paths) = result else {
                    return Err("Archive drag returned no files".into());
                };
                self.retained.lock().push(temp);
                Ok(paths)
            })
            .as_deref()
            .map_err(Clone::clone)
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.paths
            .get()
            .and_then(|result| result.as_ref().err())
            .map(String::as_str)
    }
}

impl Drop for ArchiveDrag {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn member_selection(targets: &[(PathBuf, bool)]) -> Option<(Location, archive::ArchiveSelection)> {
    let parent = targets.first()?.0.parent()?;
    let location = Location::parse(parent)?;
    if targets
        .iter()
        .any(|(path, _)| path.parent() != Some(parent))
    {
        return None;
    }
    let directory = location
        .directory
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let names = targets
        .iter()
        .filter_map(|(path, dir)| Some((path.file_name()?.to_string_lossy().into_owned(), *dir)));
    Some((location, archive::ArchiveSelection::new(directory, names)))
}

impl Explorer {
    pub(crate) fn copy_archive_drop(
        &mut self,
        archive: Arc<ArchiveDrag>,
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let (send, recv) = flume::bounded(1);
        spawn_thread("archive-drop", move || {
            let _ = send.send(archive.paths().map(<[_]>::to_vec));
        });
        cx.spawn(async move |view, cx| {
            let Ok(result) = recv.recv_async().await else {
                return;
            };
            let _ = view.update(cx, |this, cx| match result {
                Ok(paths) => this.transfer_paths(paths, dest, false, cx),
                Err(message) => {
                    this.error = Some(message);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn archive_drag_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }
    pub(crate) fn in_archive(&self) -> bool {
        self.current_path().and_then(Location::parse).is_some()
    }

    pub(crate) fn archive_members(
        &mut self,
        targets: Vec<(PathBuf, bool)>,
        action: Action,
        destination: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some((first, _)) = targets.first() else {
            return;
        };
        let Some((group, selection)) = member_selection(&targets) else {
            return;
        };
        let first_parent = first.parent().unwrap_or(first).to_owned();
        let names = targets
            .iter()
            .filter_map(|(path, _)| {
                path.file_name()
                    .map(|name| Arc::<str>::from(name.to_string_lossy().as_ref()))
            })
            .collect();
        let services = self.services.clone();
        let retained = cx.default_global::<members::Retained>().0.clone();
        let verb = match action {
            Action::Copy => "op.copy",
            Action::Open | Action::Extract | Action::Drag => "op.extract",
        };
        let (job, progress) = OpCenter::begin(
            cx,
            verb,
            Some((
                group
                    .archive
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                targets.len(),
            )),
        );
        let cancel = Arc::clone(&progress);
        let (tx, rx) = flume::bounded(1);
        spawn_thread("archive-member", move || {
            let result = members::run(
                &group.archive,
                group.kind,
                services.fs.as_ref(),
                services.shell.as_ref(),
                selection,
                action,
                destination,
                &cancel.cancel,
                &retained,
            );
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let result = rx.recv_async().await.unwrap_or_else(|e| Err(e.to_string()));
            let outcome = match &result {
                Ok(_) => Ok(OpOutcome::Done),
                Err(_) if progress.cancel.load(Ordering::Relaxed) => Ok(OpOutcome::Cancelled),
                Err(error) => Err(error.clone()),
            };
            cx.update(|app| OpCenter::finish(app, job, verb, &outcome));
            let _ = this.update(cx, |this, cx| {
                if matches!(outcome, Ok(OpOutcome::Cancelled)) {
                    this.notice.text = Some(t!("ops.cancelled", op = t!(verb)).into_owned());
                    cx.notify();
                    return;
                }
                match result {
                    Ok(members::Materialized::Nested(path)) => {
                        cx.emit(ExplorerEvent::OpenInNewTab {
                            path: root(&path),
                            activate: true,
                        })
                    }
                    Ok(members::Materialized::Copied(seq)) => {
                        this.handle_clipboard_set(Ok(seq), false, 0, first_parent, names, cx);
                    }
                    Ok(members::Materialized::Message(message)) if !message.is_empty() => {
                        this.notice.text = Some(message)
                    }
                    Err(message) => this.error = Some(message),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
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
