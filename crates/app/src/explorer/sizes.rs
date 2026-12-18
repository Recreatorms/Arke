//! Folder sizes (the Size column and selection totals).
//!
//! - Computed one by one on a background thread at lowest CPU and I/O priority, only after the
//!   listing completes and only on local disks (network locations are skipped, like thumbnails).
//!   Canceled when the folder changes. At most [`WALKS_AT_ONCE`] walks run at a time across all
//!   windows and tabs.
//! - Only subfolders that are needed are computed: the ones drawn on screen (scrolling computes
//!   more), the selected ones (for the selection total), or all of them when sorting by size. A
//!   home folder whose big subfolders are further down no longer walks them all on opening.
//! - Results go in an app-wide cache ([`SharedSizes`]). A folder computed in the last
//!   [`REUSE_FOR`] whose modified time is unchanged is not walked again: going back to a folder,
//!   opening it in another tab, or restarting Arke reuses the saved totals. Older values are shown
//!   while recomputing. F5 recomputes everything.
//! - A walk also records the totals of the folders up to [`SEED_DEPTH`] levels below each
//!   subfolder, so opening one of those finds its subfolders already computed (same amount of
//!   walking).
//! - A change seen in a folder (a tab's watcher) marks the cached sizes of that folder and every
//!   folder above it out of date, so going up recomputes them (showing the old values meanwhile),
//!   and so does a list that shows one of those folders as a row, in this tab or another: its row
//!   is walked again once on screen ([`Explorer::refresh_outdated_sizes`], #1349). Changes deeper
//!   down that no tab watches show after [`REUSE_FOR`] or F5.
//! - New subfolders, or ones whose mtime changed (direct children added or removed), are recomputed
//!   without F5. This only runs when the listing version changes, not on every render.
//! - Volumes the search index follows live through the change journal (background service) are
//!   answered from the index where it covers the requested subfolder. A walk reuses complete
//!   cached descendants, including when a parent is computed after its children.
//! - Can be turned off with the "Calculate folder sizes" setting.
//! - Folders among search results show what the cache knows; none is walked for them
//!   ([`Explorer::hit_size`]).
//! - One folder's total outside the list (the preview pane's folder, the status row's) goes
//!   through [`TotalWalk`]: the same cache and walk slots, one walk for the one folder, stopped
//!   when it is no longer wanted. The status row's is asked for by a click; with the setting off
//!   so is the preview pane's, and so are selected folders' sizes the selection's total leaves
//!   out (#991, `asked_sizes.rs`).
//! - Sorting by size uses these values for folders (`Explorer::ensure_sorted`); any change bumps
//!   `rev` so the list re-sorts.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read as _, Write as _};
use std::ops::Bound::{Excluded, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use arke_core::EntryKind;
use arke_core::dirsize::DirSize;
use arke_core::archive_path::in_archive;
use arke_core::fs::Fs;
use arke_core::index::IndexedDirSize;
use arke_core::site::off_disk;
use gpui::{App, Context, Global};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};

use super::{AppEvent, Explorer, spawn_thread};

/// How long a computed size is used as is when its folder's modified time hasn't changed.
pub(crate) const REUSE_FOR: Duration = Duration::from_hours(24);
/// Levels below each subfolder whose totals a walk also keeps.
const SEED_DEPTH: usize = 2;
/// Folder walks running at once, app-wide (each is one low-priority thread).
const WALKS_AT_ONCE: usize = 2;
/// Cached sizes kept; beyond this the expired ones go, then all.
const CACHE_MAX: usize = 100_000;
const STORE_LIMIT: u64 = 32 << 20;

/// A computed folder size.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Known {
    bytes: u64,
    /// Older caches have only bytes and may contain undercounts.
    #[serde(default)]
    files: Option<u64>,
    /// The folder's modified time when computed, as its parent lists it.
    modified: Option<SystemTime>,
    at: SystemTime,
    /// Something inside changed since: walk again, but show this meanwhile.
    outdated: bool,
}

impl Known {
    fn reusable(&self, modified: Option<SystemTime>) -> bool {
        self.files.is_some() && self.modified == modified && self.recent()
    }

    /// [`Self::reusable`] for a time from the search index, which keeps whole seconds.
    fn reusable_to_the_second(&self, modified: Option<SystemTime>) -> bool {
        let secs = |time: Option<SystemTime>| {
            time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
        };
        secs(self.modified) == secs(modified) && self.recent()
    }

    fn recent(&self) -> bool {
        !self.outdated && self.at.elapsed().is_ok_and(|age| age < REUSE_FOR)
    }
    fn total(&self, modified: Option<SystemTime>) -> Option<DirSize> {
        self.reusable(modified).then_some(DirSize {
            bytes: self.bytes,
            files: self.files?,
            partial: false,
        })
    }
}

/// Folder sizes shared by all windows, tabs and their background walks.
#[derive(Default)]
pub(crate) struct SharedSizes {
    known: Mutex<BTreeMap<PathBuf, Known>>,
    /// Counts the times a size went out of date, so a list can tell with one load that sizes it
    /// shows may have (#1349).
    outdated_rev: AtomicU64,
    /// Walks running right now.
    walking: Mutex<HashSet<PathBuf>>,
    walk_done: Condvar,
    store: Option<SizeStore>,
}

struct SizeStore {
    path: PathBuf,
    loaded: OnceLock<()>,
    changed: flume::Sender<()>,
    dirty: AtomicBool,
    writing: Mutex<()>,
    // Watch notifications can arrive before lazy loading has merged the on-disk entries.
    invalidated: Mutex<HashSet<PathBuf>>,
}

/// One of the [`WALKS_AT_ONCE`] walk slots; frees it when dropped.
struct WalkSlot<'a> {
    shared: &'a SharedSizes,
    path: PathBuf,
}

impl Drop for WalkSlot<'_> {
    fn drop(&mut self) {
        self.shared.walking.lock().remove(&self.path);
        self.shared.walk_done.notify_all();
    }
}

impl SharedSizes {
    #[cfg(not(test))]
    fn persistent(path: PathBuf) -> Arc<Self> {
        let (changed, dirty) = flume::bounded(1);
        let shared = Arc::new(Self {
            store: Some(SizeStore {
                path,
                loaded: OnceLock::new(),
                changed,
                dirty: AtomicBool::new(false),
                writing: Mutex::default(),
                invalidated: Mutex::default(),
            }),
            ..Self::default()
        });
        let owner = Arc::downgrade(&shared);
        spawn_thread("folder-size-cache", move || {
            if let Some(shared) = owner.upgrade() {
                shared.load();
            }
            crate::platform::sys::lower_io_priority();
            while dirty.recv().is_ok() {
                // A whole batch of scans (including their seeded descendants) is written together.
                std::thread::sleep(Duration::from_secs(30));
                while dirty.try_recv().is_ok() {}
                let Some(shared) = owner.upgrade() else {
                    break;
                };
                if let Err(error) = shared.save() {
                    log::debug!("folder size cache: {error}");
                }
            }
        });
        shared
    }

    fn load(&self) {
        let Some(store) = &self.store else {
            return;
        };
        store.loaded.get_or_init(|| {
            let saved = read_sizes(&store.path);
            // Use the same lock order (invalidated, known) as a watcher.
            let mut invalidated = store.invalidated.lock();
            let mut known = self.known.lock();
            for (path, entry) in saved {
                if known.len() >= CACHE_MAX {
                    break;
                }
                if !invalidated.contains(&path) {
                    // A live index lookup can finish while the persisted cache is loading.
                    known.entry(path).or_insert(entry);
                }
            }
            drop(known);
            invalidated.clear();
        });
    }

    #[cfg_attr(test, expect(dead_code, reason = "tests use an in-memory cache"))]
    fn save(&self) -> std::io::Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let _writing = store.writing.lock();
        if !store.dirty.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        self.load();
        let snapshot = self
            .known
            .lock()
            .iter()
            .filter(|(path, entry)| {
                path.to_str().is_some()
                    && entry
                        .modified
                        .is_some_and(|time| time >= SystemTime::UNIX_EPOCH)
                    && entry.reusable(entry.modified)
            })
            .map(|(path, entry)| (path.clone(), *entry))
            .collect();
        write_sizes(&store.path, &snapshot)
    }

    fn changed(&self) {
        if let Some(store) = &self.store {
            store.dirty.store(true, Ordering::Release);
            let _ = store.changed.try_send(());
        }
    }

    fn get(&self, path: &Path) -> Option<Known> {
        self.known.lock().get(path).copied()
    }

    fn reusable(&self, path: &Path, modified: Option<SystemTime>) -> Option<DirSize> {
        self.get(path)?.total(modified)
    }

    /// A recently visited subtree is cheaper to assemble from cached totals than to sum again
    /// through the index. The ordered cache finds a descendant without scanning the entire cache.
    fn has_cached_descendants(&self, path: &Path) -> bool {
        self.known
            .lock()
            .range::<Path, _>((Excluded(path), Unbounded))
            .take(32)
            .take_while(|(child, _)| child.starts_with(path))
            .any(|(_, entry)| entry.modified.is_some() && entry.reusable(entry.modified))
    }

    fn put(&self, path: PathBuf, size: DirSize, modified: Option<SystemTime>) {
        if size.partial {
            return;
        }
        let mut known = self.known.lock();
        if known.len() >= CACHE_MAX && !known.contains_key(&path) {
            known.retain(|_, k| k.reusable(k.modified));
            if known.len() >= CACHE_MAX {
                known.clear();
            }
        }
        known.insert(
            path,
            Known {
                bytes: size.bytes,
                files: Some(size.files),
                modified,
                at: SystemTime::now(),
                outdated: false,
            },
        );
        drop(known);
        self.changed();
    }

    /// Something in `dir` changed: its size and those of the folders above it are out of date.
    /// They stay as the last known values (shown, and sorted by) until walked again, so a folder
    /// keeps its place in a list sorted by size instead of dropping to zero meanwhile (#161).
    /// Whether a size that was up to date is not now.
    fn outdate_with_ancestors(&self, dir: &Path) -> bool {
        let mut tracked = self.store.as_ref().map(|store| store.invalidated.lock());
        let mut known = self.known.lock();
        let track = self
            .store
            .as_ref()
            .is_some_and(|store| store.loaded.get().is_none());
        let mut changed = false;
        for path in dir.ancestors() {
            if track && let Some(paths) = tracked.as_mut() {
                paths.insert(path.to_owned());
            }
            if let Some(k) = known.get_mut(path) {
                changed |= !k.outdated;
                k.outdated = true;
            }
        }
        drop(known);
        drop(tracked);
        if changed || track {
            self.changed();
        }
        if changed {
            self.outdated_rev.fetch_add(1, Ordering::Relaxed);
        }
        changed
    }

    /// Limits parallel scans and lets a second caller wait for the first scan of the same path.
    fn walk_slot(&self, path: &Path, cancel: &AtomicBool) -> Option<WalkSlot<'_>> {
        let mut walking = self.walking.lock();
        while walking.len() >= WALKS_AT_ONCE || walking.contains(path) {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            self.walk_done
                .wait_for(&mut walking, Duration::from_millis(250));
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        walking.insert(path.to_owned());
        drop(walking);
        Some(WalkSlot {
            shared: self,
            path: path.to_owned(),
        })
    }

    /// The total size of the folder `path`, for a place that shows one folder's size (the preview
    /// pane, the status row). A recent size in
    /// the cache is used as it is; otherwise the folder is walked (waiting for one of the
    /// [`WALKS_AT_ONCE`] slots, like the list's) and the totals found on the way are kept for the
    /// list. `None` if cancelled or the folder can't be read. Background thread.
    fn total_of(&self, fs: &dyn Fs, path: &Path, cancel: &AtomicBool) -> Option<u64> {
        // The folder's own time, as its parent lists it, which the cache compares.
        let modified = fs.stat(path).ok().and_then(|entry| entry.modified);
        self.size_for(fs, path, modified, true, cancel, || None)
            .map(|size| size.bytes)
    }

    /// Cache hits bypass the index and the walk queue. If a folder's descendants have already
    /// been computed, read its own entries and add those totals without opening the descendants.
    fn size_for(
        &self,
        fs: &dyn Fs,
        path: &Path,
        modified: Option<SystemTime>,
        reuse: bool,
        cancel: &AtomicBool,
        indexed: impl FnOnce() -> Option<DirSize>,
    ) -> Option<DirSize> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let cached = || reuse.then(|| self.reusable(path, modified)).flatten();
        if let Some(size) = cached() {
            return Some(size);
        }
        if reuse {
            self.load();
            if let Some(size) = cached() {
                return Some(size);
            }
        }
        if !(reuse && self.has_cached_descendants(path))
            && let Some(size) = indexed()
        {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            self.put(path.to_owned(), size, modified);
            return Some(size);
        }

        let _slot = self.walk_slot(path, cancel)?;
        if let Some(size) = cached() {
            return Some(size);
        }
        let size = arke_core::dirsize::dir_size_tree_cached(
            fs,
            path,
            SEED_DEPTH,
            cancel,
            &mut |child, at| {
                (reuse && at.is_some())
                    .then(|| self.reusable(child, at))
                    .flatten()
            },
            &mut |sub| self.put(sub.path, sub.size, sub.modified),
        )?;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        self.put(path.to_owned(), size, modified);
        Some(size)
    }

    /// The total of the folder `path` if the cache has a recent one; nothing is walked.
    /// Background thread (the folder's time is read).
    fn cached_total(&self, fs: &dyn Fs, path: &Path) -> Option<u64> {
        let modified = fs.stat(path).ok().and_then(|e| e.modified);
        self.load();
        self.reusable(path, modified).map(|size| size.bytes)
    }
}

fn read_sizes(path: &Path) -> HashMap<PathBuf, Known> {
    let Ok(file) = std::fs::File::open(path) else {
        return HashMap::new();
    };
    if !file.metadata().is_ok_and(|meta| meta.len() <= STORE_LIMIT) {
        return HashMap::new();
    }
    let items: HashMap<PathBuf, Known> =
        serde_json::from_reader(std::io::BufReader::new(file.take(STORE_LIMIT)))
            .unwrap_or_default();
    items
        .into_iter()
        .filter(|(path, entry)| {
            path.is_absolute() && entry.modified.is_some() && entry.reusable(entry.modified)
        })
        .take(CACHE_MAX)
        .collect()
}

fn write_sizes(path: &Path, sizes: &HashMap<PathBuf, Known>) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = std::io::BufWriter::new(temp.as_file_mut());
    serde_json::to_writer(&mut writer, sizes)?;
    writer.flush()?;
    drop(writer);
    if temp.as_file().metadata()?.len() > STORE_LIMIT {
        return Ok(());
    }
    temp.persist(path)?;
    Ok(())
}

#[derive(Default)]
struct SizeCache {
    shared: Arc<SharedSizes>,
    #[cfg(not(test))]
    _quit: Option<gpui::Subscription>,
}

impl Global for SizeCache {}

fn shared(cx: &mut App) -> Arc<SharedSizes> {
    #[cfg(not(test))]
    if !cx.has_global::<SizeCache>()
        && let Some(path) = arke_platform::paths::local_dir()
    {
        let shared = SharedSizes::persistent(path.join("folder-sizes-v1.json"));
        let saving = Arc::clone(&shared);
        let quit = cx.on_app_quit(move |app| {
            let shared = Arc::clone(&saving);
            let executor = app.background_executor().clone();
            async move {
                executor
                    .spawn(async move {
                        let _ = shared.save();
                    })
                    .await;
            }
        });
        cx.set_global(SizeCache {
            shared: Arc::clone(&shared),
            _quit: Some(quit),
        });
        return shared;
    }
    Arc::clone(&cx.default_global::<SizeCache>().shared)
}

/// F5 on folders whose sizes were asked for: the next ask walks them again.
pub(crate) fn outdate(folders: impl Iterator<Item = PathBuf>, cx: &mut App) {
    let shared = shared(cx);
    let mut changed = false;
    for folder in folders {
        changed |= shared.outdate_with_ancestors(&folder);
    }
    if changed {
        cx.set_global(SizesOutdated);
    }
}

/// Written when a known size went out of date, so the lists that show it, in any tab or window,
/// look again (`redraw::Stores::SIZES`). A global of its own: the cache's is "written" by every
/// read of it ([`shared`]).
pub(crate) struct SizesOutdated;

impl Global for SizesOutdated {}

/// What a place that shows one folder's total size knows of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Total {
    /// Being worked out.
    Calculating,
    /// Done.
    Known(u64),
    /// The folder couldn't be read, or the place isn't one that is walked (a server).
    Unknown,
    /// Not worked out, and not known from before: with "Calculate folder sizes" off, a click
    /// asks for it (#991).
    Ask,
}

impl Total {
    /// What was found, as a result of a read: `None` is a folder that couldn't be read.
    pub(crate) const fn found(bytes: Option<u64>) -> Self {
        match bytes {
            Some(bytes) => Self::Known(bytes),
            None => Self::Unknown,
        }
    }
}

/// How much is in the folder `path` of an archive, as its index says. Background thread.
fn archived_total(fs: &dyn Fs, path: &Path) -> Option<u64> {
    fs.archive_facts(path).ok().map(|facts| facts.folder.size)
}

/// A background walk for one folder's total, which stops when it is dropped or [`Self::stop`]ped
/// (the selection moved on, the folder was left).
pub(super) struct TotalWalk {
    cancel: Arc<AtomicBool>,
}

impl TotalWalk {
    /// Virtual folders aren't paths the filesystem walker can read. In particular,
    /// joining a server's "C:" row to its URL must never start a local walk.
    pub(super) fn supported(path: &Path) -> bool {
        !off_disk(path)
    }

    /// Starts working out the total of `path` on a low-priority thread; `done` is called from it
    /// with the result (`None`: unreadable, or stopped meanwhile). Nothing is walked for a folder
    /// on a server, nor for one in an archive, which says it ([`archived_total`]).
    pub(super) fn start(
        path: PathBuf,
        fs: Arc<dyn Fs>,
        cx: &mut App,
        done: impl FnOnce(Option<u64>) + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let walk = Self {
            cancel: Arc::clone(&cancel),
        };
        if in_archive(&path) {
            spawn_thread("folder-total", move || done(archived_total(&*fs, &path)));
            return walk;
        }
        if !Self::supported(&path) {
            done(None);
            return walk;
        }
        let shared = shared(cx);
        spawn_thread("folder-total", move || {
            // Not in tests, as the list's workers (see `start_size_worker`).
            #[cfg(not(test))]
            crate::platform::sys::lower_io_priority();
            let bytes = shared.total_of(&*fs, &path, &cancel);
            done(bytes);
        });
        walk
    }

    /// What the cache already knows of `path`'s total (a recent walk of the list's, or an earlier
    /// ask), on a background thread: `done` gets [`Total::Known`], or [`Total::Ask`] when it knows
    /// nothing ([`Total::Unknown`] for a folder that isn't on this disk). Nothing is walked.
    pub(super) fn cached(
        path: PathBuf,
        fs: Arc<dyn Fs>,
        cx: &mut App,
        done: impl FnOnce(Total) + Send + 'static,
    ) -> Self {
        let walk = Self {
            cancel: Arc::new(AtomicBool::new(false)),
        };
        if in_archive(&path) {
            spawn_thread("folder-total", move || {
                done(archived_total(&*fs, &path).map_or(Total::Unknown, Total::Known));
            });
            return walk;
        }
        if !Self::supported(&path) {
            done(Total::Unknown);
            return walk;
        }
        let shared = shared(cx);
        spawn_thread("folder-total", move || {
            done(
                shared
                    .cached_total(&*fs, &path)
                    .map_or(Total::Ask, Total::Known),
            );
        });
        walk
    }

    /// Works out the totals of `paths` one after the other on a low-priority thread (the
    /// selected folders the status row was asked about, #991); `each` is called from it with each
    /// result (`None`: unreadable, or not on this disk). Stops at the next folder once dropped.
    pub(super) fn start_each(
        paths: Vec<PathBuf>,
        fs: Arc<dyn Fs>,
        cx: &mut App,
        each: impl Fn(PathBuf, Option<u64>) + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let walk = Self {
            cancel: Arc::clone(&cancel),
        };
        let shared = shared(cx);
        spawn_thread("folder-totals", move || {
            #[cfg(not(test))]
            crate::platform::sys::lower_io_priority();
            for path in paths {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let bytes = if in_archive(&path) {
                    archived_total(&*fs, &path)
                } else if Self::supported(&path) {
                    shared.total_of(&*fs, &path, &cancel)
                } else {
                    None
                };
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                each(path, bytes);
            }
        });
        walk
    }

    /// Stops the walk; its result, if it still arrives, is `None`.
    pub(super) fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for TotalWalk {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Sizes of subfolders in this tab's current folder.
#[derive(Default)]
pub(crate) struct FolderSizes {
    /// Folder that `sizes` belongs to (computing or done)
    dir: Option<PathBuf>,
    /// Shared as `Arc` so background sorting doesn't copy it
    sizes: Arc<HashMap<Arc<str>, u64>>,
    /// Handed to the worker, not computed yet
    pending: HashSet<Arc<str>>,
    /// Not handed to the worker yet: off screen, not selected, not sorting by size
    waiting: HashMap<Arc<str>, Option<SystemTime>>,
    /// The worker's queue for `dir`
    queue: Option<Arc<SizeQueue>>,
    /// Bumped whenever `sizes` changes
    rev: u64,
    /// F5: recompute everything after the listing completes (old values stay visible)
    stale: bool,
    /// Each subfolder's mtime when computed (recompute if it changes)
    seen: HashMap<Arc<str>, Option<SystemTime>>,
    /// Listing version at the last recompute check
    checked_version: u64,
    /// [`SharedSizes::outdated_rev`] when the sizes were last looked at for ones gone out of date
    outdated_seen: u64,
    /// Tree revision and listing version when the expanded folders were last looked at
    /// ([`Explorer::track_expanded_folders`])
    tree_checked: Option<(u64, u64)>,
    /// What the app knows of every folder, while the setting is on: the search results show the
    /// sizes in it ([`Explorer::hit_size`]).
    shared: Option<Arc<SharedSizes>>,
}

/// Subfolders for one tab's worker thread to compute, in order. The thread runs while there is
/// work and quits when the queue is empty; adding more starts it again.
struct SizeQueue {
    dir: PathBuf,
    /// Take sizes another tab computed meanwhile (not after F5)
    reuse: bool,
    cancel: AtomicBool,
    /// The queue, and whether a thread is working on it.
    todo: Mutex<(Todo, bool)>,
}

type Todo = VecDeque<(Arc<str>, Option<SystemTime>)>;

/// A tab's size worker. If it stops without finishing its queue, the list must not wait for
/// those folders forever before sorting by size: a folder it panicked on is reported unknown
/// and the rest are left for a new worker ([`Explorer::handle_folder_size`] starts one); if its
/// thread couldn't start at all, they are all reported unknown.
struct SizeWorker {
    queue: Arc<SizeQueue>,
    tx: flume::Sender<AppEvent>,
    /// The thread started.
    started: bool,
    /// The folder being computed.
    current: Option<Arc<str>>,
    /// Stopped as it should: the queue ran out or the folder was left.
    finished: bool,
}

impl SizeWorker {
    fn send(&self, name: Arc<str>, bytes: Option<u64>) {
        let _ = self.tx.send(AppEvent::FolderSize {
            dir: self.queue.dir.clone(),
            name,
            bytes,
        });
    }

    const fn finish(&mut self) {
        self.finished = true;
    }
}

impl Drop for SizeWorker {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let lost: Vec<Arc<str>> = {
            let mut todo = self.queue.todo.lock();
            // No thread works on the queue anymore: the next request starts one.
            todo.1 = false;
            match self.current.take() {
                Some(name) if self.started => vec![name],
                current => current
                    .into_iter()
                    .chain(todo.0.drain(..).map(|(name, _)| name))
                    .collect(),
            }
        };
        log::warn!(
            "folder sizes stopped in {}: {} left unknown",
            self.queue.dir.display(),
            lost.len()
        );
        for name in lost {
            self.send(name, None);
        }
    }
}

impl FolderSizes {
    fn stop(&mut self) {
        if let Some(queue) = self.queue.take() {
            queue.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Recompute after the listing reloads (F5).
    pub(crate) fn invalidate(&mut self) {
        self.stop();
        self.stale = true;
    }

    /// Drop everything (folder changed or setting turned off).
    fn clear(&mut self) {
        self.stop();
        self.dir = None;
        self.stale = false;
        self.pending.clear();
        self.waiting.clear();
        self.seen.clear();
        self.tree_checked = None;
        if !self.sizes.is_empty() {
            self.sizes = Arc::default();
            self.rev += 1;
        }
    }

    /// "Calculate folder sizes" is on, as of the last frame.
    pub(super) const fn is_on(&self) -> bool {
        self.shared.is_some()
    }

    /// Whether the sizes are those [`Self::set_known`] last got for `dir` at `revision`.
    pub(super) fn is_from(&self, dir: &Path, revision: u64) -> bool {
        self.of(dir) && self.checked_version == revision
    }

    /// The sizes of `dir`'s subfolders are known without a walk: an archive says them.
    pub(super) fn set_known(&mut self, dir: PathBuf, sizes: HashMap<Arc<str>, u64>, revision: u64) {
        self.clear();
        self.dir = Some(dir);
        self.sizes = Arc::new(sizes);
        self.rev += 1;
        self.checked_version = revision;
    }

    /// Whether the sizes are of `dir`'s subfolders.
    pub(crate) fn of(&self, dir: &Path) -> bool {
        self.dir.as_deref() == Some(dir)
    }

    /// Some folders are still being computed.
    pub(crate) fn computing(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Revision of the computed sizes, if any (sorting uses it to decide whether to re-sort).
    pub(crate) fn revision(&self) -> Option<u64> {
        (!self.sizes.is_empty()).then_some(self.rev)
    }

    /// Current sizes (name -> bytes) for sorting.
    pub(crate) fn snapshot(&self) -> Arc<HashMap<Arc<str>, u64>> {
        Arc::clone(&self.sizes)
    }
}

impl Drop for FolderSizes {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the Size column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderSize {
    /// Not computed (setting off, network location)
    Unknown,
    /// Done; `fresh` means computed this time (or recently enough to reuse) rather than an old
    /// cached value
    Known { bytes: u64, fresh: bool },
    /// Still computing (or waiting to be shown) with no old value
    Computing,
}

/// The "Calculate folder sizes" setting.
pub(super) fn enabled(cx: &App) -> bool {
    cx.try_global::<crate::settings::GlobalSettings>()
        .is_some_and(|g| g.0.read(cx).settings.folder_sizes)
}

/// Subfolder names with their modified times, as listed.
type Subfolders = Vec<(Arc<str>, Option<SystemTime>)>;

impl Explorer {
    /// Before each render: once the current folder is listed, look up what is known and hand
    /// what isn't to the worker (the ones on screen, selected, or all when sorting by size).
    pub(super) fn sync_folder_sizes(&mut self, cx: &mut Context<Self>) {
        let calculate = enabled(cx);
        if calculate != self.folder_sizes.shared.is_some() {
            self.folder_sizes.shared = calculate.then(|| shared(cx));
        }
        let on = calculate && !self.search.mode && !self.display_path().is_some_and(in_archive);
        let shown = self.model.as_ref().map(|m| m.path.as_path());
        let archived = shown.is_some_and(in_archive);
        // Folder changed (or turned off): drop the previous folder's sizes, or same-named
        // subfolders would show wrong values.
        if self.folder_sizes.dir.is_some() && (!on || self.folder_sizes.dir.as_deref() != shown) {
            self.folder_sizes.clear();
            self.ensure_sorted(cx);
        }
        if !on {
            return;
        }
        // Nothing to walk in an archive: it says how much is in each folder.
        if archived {
            self.sync_archived_sizes(cx);
            return;
        }
        let Some(model) = self.model.as_ref().filter(|m| m.complete) else {
            return;
        };
        if self.folder_sizes.dir.as_deref() == Some(model.path.as_path())
            && !self.folder_sizes.stale
        {
            self.refresh_changed_sizes();
            self.refresh_outdated_sizes(cx);
            self.track_expanded_folders(cx);
            self.request_needed_sizes(cx);
            return;
        }
        let path = model.path.clone();
        // Skip network locations; while the local check is still running, wait (it redraws when
        // done).
        if !self.media.update(cx, |m, _| m.media_allowed(&path)) {
            return;
        }
        let dirs: Subfolders = model
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::Dir)
            .map(|e| (Arc::clone(&e.name), e.modified))
            .collect();
        self.folder_sizes.checked_version = model.version;
        self.folder_sizes.stop();
        // F5 walks everything again; otherwise recent sizes are used as they are.
        let reuse = !std::mem::take(&mut self.folder_sizes.stale);
        let shared = shared(cx);
        // Read before the sizes are, so one marked meanwhile is seen at the next look.
        self.folder_sizes.outdated_seen = shared.outdated_rev.load(Ordering::Relaxed);
        let mut sizes = HashMap::new();
        let mut waiting = HashMap::new();
        for (name, modified) in &dirs {
            let known = shared.get(&path.join(&**name));
            if let Some(known) = known {
                sizes.insert(Arc::clone(name), known.bytes);
            }
            if !(reuse && known.is_some_and(|k| k.reusable(*modified))) {
                waiting.insert(Arc::clone(name), *modified);
            }
        }
        self.folder_sizes.sizes = Arc::new(sizes);
        self.folder_sizes.rev += 1;
        self.folder_sizes.pending.clear();
        self.folder_sizes.waiting = waiting;
        self.folder_sizes.seen = dirs.into_iter().collect();
        self.folder_sizes.tree_checked = None;
        self.folder_sizes.dir = Some(path.clone());
        self.folder_sizes.queue = Some(Arc::new(SizeQueue {
            dir: path,
            reuse,
            cancel: AtomicBool::new(false),
            todo: Mutex::default(),
        }));
        self.track_expanded_folders(cx);
        // With previous values, sort by them first when sorting by size.
        self.ensure_sorted(cx);
        self.request_needed_sizes(cx);
    }

    /// Hands waiting subfolders to the worker when something needs them: sorting by size (all),
    /// or a selection total (the selected ones). Those on screen are asked for by the list itself
    /// ([`Self::folder_sizes_shown`]).
    fn request_needed_sizes(&mut self, cx: &mut App) {
        if self.folder_sizes.waiting.is_empty() {
            return;
        }
        let names: Vec<Arc<str>> = if self.sort.uses(arke_core::SortColumn::Size) {
            // In the list's order (the worker takes one at a time): a map's order was random, so
            // a slow folder could come first and hold up the rest at random.
            let in_list: Vec<Arc<str>> = self.model.as_ref().map_or_default(|m| {
                m.entries
                    .iter()
                    .filter(|e| self.folder_sizes.waiting.contains_key(&e.name))
                    .map(|e| Arc::clone(&e.name))
                    .collect()
            });
            // Anything waiting that the listing no longer has goes last. Not the rows of expanded
            // folders: the sort doesn't use them, so they are computed once on screen.
            let listed: std::collections::HashSet<&Arc<str>> = in_list.iter().collect();
            let rest: Vec<Arc<str>> = self
                .folder_sizes
                .waiting
                .keys()
                .filter(|n| !listed.contains(n) && arke_core::tree::parent(n).is_none())
                .cloned()
                .collect();
            drop(listed);
            let mut names = in_list;
            names.extend(rest);
            names
        } else if self.selection.len() > super::view::SIZE_SUM_MAX {
            // No total is shown for that many.
            return;
        } else {
            self.selection
                .names()
                .filter(|n| self.folder_sizes.waiting.contains_key(*n))
                .cloned()
                .collect()
        };
        self.request_sizes(names, cx);
    }

    /// The list is drawing rows `range` of `entries`: subfolders among them that are still
    /// waiting get computed next.
    pub(super) fn folder_sizes_shown(
        &mut self,
        entries: &[arke_core::Entry],
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.folder_sizes.waiting.is_empty() {
            return;
        }
        // The list may ask for rows past the end.
        let end = range.end.min(entries.len());
        let shown: Vec<Arc<str>> = entries
            .get(range.start.min(end)..end)
            .unwrap_or_default()
            .iter()
            .filter(|e| self.folder_sizes.waiting.contains_key(&e.name))
            .map(|e| Arc::clone(&e.name))
            .collect();
        if shown.is_empty() {
            return;
        }
        // Not while drawing: the worker's results come back as events anyway.
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| this.request_sizes(shown, cx));
        });
    }

    /// Moves `names` from waiting to the worker's queue, starting the worker if it is idle.
    fn request_sizes(&mut self, names: Vec<Arc<str>>, cx: &mut App) {
        let mut todo: Subfolders = Vec::new();
        let dir = self.folder_sizes.dir.clone();
        for name in names {
            // A folder an operation is deleting or moving right now stays waiting: walked while it
            // emptied, it was walked again at every change, and deleting 20,000 files took three
            // times as long (42.7 s against 13.8 s, 12-18). Its row asks again once drawn after.
            if dir
                .as_ref()
                .is_some_and(|d| arke_core::watches::held(&d.join(&*name)))
            {
                continue;
            }
            if let Some(modified) = self.folder_sizes.waiting.remove(&name) {
                self.folder_sizes.pending.insert(Arc::clone(&name));
                todo.push((name, modified));
            }
        }
        if todo.is_empty() {
            return;
        }
        self.enqueue_sizes(todo, cx);
    }

    fn enqueue_sizes(&mut self, todo: Subfolders, cx: &mut App) {
        let Some(queue) = self.folder_sizes.queue.clone() else {
            return;
        };
        let start = {
            let mut guard = queue.todo.lock();
            guard.0.extend(todo);
            !std::mem::replace(&mut guard.1, true)
        };
        if start {
            self.start_size_worker(queue, cx);
        }
    }

    /// Listing changed (watcher saw adds or edits): recompute new subfolders and ones whose mtime
    /// changed.
    fn refresh_changed_sizes(&mut self) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        if model.version == self.folder_sizes.checked_version || self.folder_sizes.computing() {
            return;
        }
        self.folder_sizes.checked_version = model.version;
        let changed: Subfolders = model
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::Dir)
            .filter(|e| self.folder_sizes.seen.get(&e.name) != Some(&e.modified))
            .map(|e| (Arc::clone(&e.name), e.modified))
            .collect();
        if changed.is_empty() {
            return;
        }
        self.folder_sizes.seen.extend(changed.iter().cloned());
        // Like the rest: computed once on screen (or needed by the sort or the selection).
        self.folder_sizes.waiting.extend(changed);
    }

    /// Sizes shown that went out of date since the last look (#1349): something changed deep
    /// inside a subfolder, which no change in this listing shows, and another tab's watcher, or an
    /// operation, marked its cached size. They are walked again like any other size that waits:
    /// once on screen, or needed by the sort or the selection, and show the old value meanwhile.
    /// A load per frame when nothing changed.
    fn refresh_outdated_sizes(&mut self, cx: &mut App) {
        let Some(dir) = self.folder_sizes.dir.clone() else {
            return;
        };
        let shared = shared(cx);
        let rev = shared.outdated_rev.load(Ordering::Relaxed);
        if rev == self.folder_sizes.outdated_seen {
            return;
        }
        self.folder_sizes.outdated_seen = rev;
        let mut stale = Vec::new();
        {
            let known = shared.known.lock();
            for (name, modified) in &self.folder_sizes.seen {
                // Already being worked out, or waiting to be.
                if self.folder_sizes.pending.contains(name)
                    || self.folder_sizes.waiting.contains_key(name)
                {
                    continue;
                }
                if known.get(&dir.join(&**name)).is_some_and(|k| k.outdated) {
                    stale.push((Arc::clone(name), *modified));
                }
            }
        }
        self.folder_sizes.waiting.extend(stale);
    }

    /// The folders inside expanded folders (the Details view's tree, #1193) get sizes too, like
    /// the folder's own subfolders: their rows are named by their path from the folder shown, so
    /// they go in the same tables without meeting a subfolder's name. What the cache knows is shown
    /// at once (a walk of the subfolder above already kept the levels below it); the rest is
    /// computed once on screen or selected. Looked at only when an expansion or a listing changes,
    /// not on every render.
    fn track_expanded_folders(&mut self, cx: &mut App) {
        let Some(version) = self.model.as_ref().map(|m| m.version) else {
            return;
        };
        let mark = (self.tree_revision(), version);
        if self.folder_sizes.tree_checked == Some(mark) {
            return;
        }
        self.folder_sizes.tree_checked = Some(mark);
        let (Some(dir), Some(queue)) = (
            self.folder_sizes.dir.clone(),
            self.folder_sizes.queue.clone(),
        ) else {
            return;
        };
        let Some(entries) = self.tree_view() else {
            return;
        };
        let shared = shared(cx);
        let mut changed = false;
        for entry in entries
            .iter()
            .filter(|e| e.kind == EntryKind::Dir && arke_core::tree::parent(&e.name).is_some())
        {
            if self.folder_sizes.seen.get(&entry.name) == Some(&entry.modified) {
                continue;
            }
            let name = Arc::clone(&entry.name);
            self.folder_sizes
                .seen
                .insert(Arc::clone(&name), entry.modified);
            let known = shared.get(&dir.join(&*name));
            if let Some(known) = known {
                Arc::make_mut(&mut self.folder_sizes.sizes).insert(Arc::clone(&name), known.bytes);
                changed = true;
            }
            if !(queue.reuse && known.is_some_and(|k| k.reusable(entry.modified))) {
                self.folder_sizes.waiting.insert(name, entry.modified);
            }
        }
        if changed {
            self.folder_sizes.rev += 1;
        }
    }

    /// Computes the queued subfolders on a background thread, from the index when it covers the
    /// folder, otherwise one by one by walking. Quits when the queue is empty.
    fn start_size_worker(&self, queue: Arc<SizeQueue>, cx: &mut App) {
        let fs = Arc::clone(&self.services.fs);
        let index = crate::global_search::GlobalSearch::local_service(cx);
        let shared = shared(cx);
        // Made out here so that a thread that can't start reports its folders too.
        let mut worker = SizeWorker {
            queue,
            tx: self.events_tx.clone(),
            started: false,
            current: None,
            finished: false,
        };
        spawn_thread("folder-sizes", move || {
            worker.started = true;
            // Not in tests: a lowest-priority thread can starve for many seconds while the whole
            // suite saturates the CPU, and the tests wait on it with a wall-clock deadline.
            #[cfg(not(test))]
            crate::platform::sys::lower_io_priority();
            let queue = Arc::clone(&worker.queue);
            let path = &queue.dir;
            let cancel = &queue.cancel;
            // Query this folder once, only when a queued entry has no cached size.
            let mut indexed: Option<HashMap<String, IndexedDirSize>> = None;
            loop {
                let next = {
                    let mut guard = queue.todo.lock();
                    let next = guard.0.pop_front();
                    if next.is_none() {
                        guard.1 = false;
                    }
                    next
                };
                let Some((name, modified)) = next else {
                    worker.finish();
                    return;
                };
                if cancel.load(Ordering::Relaxed) {
                    worker.finish();
                    return;
                }
                worker.current = Some(Arc::clone(&name));
                let full = path.join(&*name);
                let size = shared.size_for(&*fs, &full, modified, queue.reuse, cancel, || {
                    let service = index.as_ref()?;
                    let child = indexed
                        .get_or_insert_with(|| {
                            service
                                .child_dir_size_parts(path, cancel)
                                .map_or_default(|sizes| {
                                    sizes
                                        .into_iter()
                                        .map(|size| (size.name.to_lowercase(), size))
                                        .collect()
                                })
                        })
                        .remove(&name.to_lowercase())?;
                    service
                        .complete_dir_size(child, cancel, |branch| {
                            let at = fs.stat(branch).ok().and_then(|entry| entry.modified);
                            shared.size_for(&*fs, branch, at, queue.reuse, cancel, || None)
                        })
                        .map(|(_, size)| size)
                });
                if cancel.load(Ordering::Relaxed) {
                    worker.finish();
                    return;
                }
                worker.current = None;
                worker.send(name, size.map(|size| size.bytes));
            }
        });
    }

    pub(super) fn handle_folder_size(
        &mut self,
        dir: &Path,
        name: Arc<str>,
        bytes: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.folder_sizes.dir.as_deref() != Some(dir) {
            return;
        }
        self.folder_sizes.pending.remove(&name);
        let before = self.folder_sizes.sizes.get(&name).copied();
        if before != bytes {
            // Same as the last value: leave it so no re-sort is needed.
            let sizes = Arc::make_mut(&mut self.folder_sizes.sizes);
            match bytes {
                Some(bytes) => sizes.insert(Arc::clone(&name), bytes),
                None => sizes.remove(&name),
            };
            self.folder_sizes.rev += 1;
        }
        // A worker that stopped on a folder (see `SizeWorker`) left the rest queued: go on.
        if let Some(queue) = self.folder_sizes.queue.clone() {
            let restart = {
                let mut todo = queue.todo.lock();
                let idle = !todo.0.is_empty() && !todo.1;
                todo.1 |= idle;
                idle
            };
            if restart {
                self.start_size_worker(queue, cx);
            }
        }
        // Re-sort when sorting by size (always once when everything is done).
        self.ensure_sorted(cx);
        cx.notify();
    }

    /// The watcher saw a change in the folder shown: cached sizes of it and the folders above it
    /// are out of date.
    pub(super) fn folder_contents_changed(&self, cx: &mut App) {
        if let Some(path) = self.model.as_ref().map(|m| m.path.as_path())
            && shared(cx).outdate_with_ancestors(path)
        {
            cx.set_global(SizesOutdated);
        }
    }

    #[cfg(test)]
    pub(crate) fn folder_sizes_computing(&self) -> bool {
        self.folder_sizes.computing()
    }

    /// How many subfolders were handed to the worker and are not computed yet.
    #[cfg(test)]
    pub(crate) fn folder_sizes_pending(&self) -> usize {
        self.folder_sizes.pending.len()
    }

    /// The folder sizes' bookkeeping, for a test that timed out waiting on them.
    #[cfg(test)]
    pub(crate) fn folder_sizes_state(&self) -> String {
        let f = &self.folder_sizes;
        let queue = f.queue.as_ref().map(|q| {
            let (todo, running) = {
                let t = q.todo.lock();
                (
                    t.0.iter().map(|x| Arc::clone(&x.0)).collect::<Vec<_>>(),
                    t.1,
                )
            };
            let cancel = q.cancel.load(Ordering::Relaxed);
            format!("todo={todo:?} running={running} cancel={cancel}")
        });
        format!(
            "dir={:?} sizes={:?} pending={:?} waiting={:?} stale={} queue={queue:?} rev={}",
            f.dir,
            f.sizes,
            f.pending,
            f.waiting.keys().collect::<Vec<_>>(),
            f.stale,
            f.rev
        )
    }

    /// What the Size column shows for subfolder `name`.
    pub(crate) fn folder_size(&self, name: &str) -> FolderSize {
        if self.folder_sizes.is_on()
            && let Some(bytes) = self.archived_size(name)
        {
            return FolderSize::Known { bytes, fresh: true };
        }
        if self.folder_sizes.dir.is_none() {
            // Not worked out by the list here: one the status row was asked for, if any.
            return self.asked_size(name);
        }
        let pending = self.folder_sizes.pending.contains(name)
            || self.folder_sizes.waiting.contains_key(name);
        match self.folder_sizes.sizes.get(name) {
            Some(&bytes) => FolderSize::Known {
                bytes,
                fresh: !pending,
            },
            None if pending => FolderSize::Computing,
            None => FolderSize::Unknown,
        }
    }

    /// What the Size column shows for a search hit that is a folder: the size the app knows from
    /// a list that worked it out, in this tab or another. Nothing is walked for a hit, as a
    /// search can find folders all over the disks, anew with every character typed.
    pub(super) fn hit_size(&self, hit: &arke_core::SearchHit) -> FolderSize {
        let Some(shared) = &self.folder_sizes.shared else {
            return FolderSize::Unknown;
        };
        let is_folder = hit.entry.kind == EntryKind::Dir;
        let Some(results) = self.search.results.as_ref().filter(|_| is_folder) else {
            return FolderSize::Unknown;
        };
        let known = shared.get(&results.root.join(&*hit.rel));
        known.map_or(FolderSize::Unknown, |known| FolderSize::Known {
            bytes: known.bytes,
            // Nothing works it out again here, so one a list would is shown as out of date.
            fresh: known.reusable_to_the_second(hit.entry.modified),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    #[expect(
        non_snake_case,
        reason = "test name identifies the function or feature under test"
    )]
    fn TestReadSizes() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("folder-sizes.json");
        let folder = dir.path().join("project");
        let modified = Some(SystemTime::now());
        let known = Known {
            bytes: 42,
            files: Some(1),
            modified,
            at: SystemTime::now(),
            outdated: false,
        };
        let stale = dir.path().join("old");
        let changed = dir.path().join("changed");
        write_sizes(
            &disk,
            &HashMap::from([
                (folder.clone(), known),
                (
                    stale,
                    Known {
                        at: SystemTime::now() - REUSE_FOR - Duration::from_secs(1),
                        ..known
                    },
                ),
                (
                    changed,
                    Known {
                        outdated: true,
                        ..known
                    },
                ),
            ]),
        )
        .unwrap();
        let restored = read_sizes(&disk);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[&folder].bytes, 42);
        assert!(restored[&folder].reusable(modified));
        assert!(!restored[&folder].reusable(None));
        std::fs::write(&disk, b"{corrupt").unwrap();
        assert!(read_sizes(&disk).is_empty());
    }

    #[test]
    #[expect(
        non_snake_case,
        reason = "test name identifies the function or feature under test"
    )]
    fn TestSizeFor() {
        let cache = SharedSizes::default();
        let fs = arke_core::fake::FakeFs::new();
        let cancel = AtomicBool::new(false);
        // Keep both scan slots occupied. Cache and index lookups must complete independently.
        let _first = cache.walk_slot(Path::new("first"), &cancel).unwrap();
        let _second = cache.walk_slot(Path::new("second"), &cancel).unwrap();
        let path = Path::new("cached");
        assert_eq!(cache.cached_total(&*fs, path), None);
        cache.put(
            path.to_owned(),
            DirSize {
                bytes: 42,
                files: 1,
                partial: false,
            },
            None,
        );
        assert_eq!(
            cache
                .size_for(&*fs, path, None, true, &cancel, || panic!(
                    "index should not be queried"
                ))
                .map(|size| size.bytes),
            Some(42)
        );
        assert_eq!(cache.cached_total(&*fs, path), Some(42));
        let indexed = Path::new("indexed");
        assert_eq!(
            cache
                .size_for(&*fs, indexed, None, true, &cancel, || Some(DirSize {
                    bytes: 9,
                    files: 1,
                    partial: false
                }))
                .map(|size| size.bytes),
            Some(9)
        );
        assert_eq!(fs.read_dir_calls(), 0);
    }

    #[test]
    fn walks_are_limited_app_wide() {
        let shared = Arc::new(SharedSizes::default());
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..6)
            .map(|n| {
                let (shared, running, most) =
                    (Arc::clone(&shared), Arc::clone(&running), Arc::clone(&most));
                std::thread::spawn(move || {
                    let never = AtomicBool::new(false);
                    let _slot = shared
                        .walk_slot(Path::new(&format!("dir{n}")), &never)
                        .unwrap();
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(50));
                    running.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), WALKS_AT_ONCE);

        // A waiting walk gives up once its folder is left.
        let held: Vec<_> = (0..WALKS_AT_ONCE)
            .map(|n| {
                shared
                    .walk_slot(Path::new(&format!("held{n}")), &AtomicBool::new(false))
                    .unwrap()
            })
            .collect();
        assert!(
            shared
                .walk_slot(Path::new("other"), &AtomicBool::new(true))
                .is_none()
        );
        drop(held);
    }

    #[test]
    #[expect(
        non_snake_case,
        reason = "test name identifies the function or feature under test"
    )]
    fn TestTotalOf() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let cache = SharedSizes::default();
        let fs = arke_core::fake::FakeFs::new();
        let at = Some(SystemTime::now());
        let next = at.map(|time| time + Duration::from_secs(1));
        let cancel = AtomicBool::new(false);
        let file = |name, bytes| arke_core::Entry::new(name, EntryKind::File, bytes, None, 0);
        let dir = |name, at| arke_core::Entry::new(name, EntryKind::Dir, 0, at, 0);
        fs.insert_dir(
            root,
            vec![dir("warm", at), dir("cold", at), file("direct", 2)],
        );
        fs.insert_dir(root.join("warm").join("deep"), vec![file("data", 10)]);
        fs.insert_dir(root.join("cold"), vec![file("data", 4)]);
        for (name, bytes, files) in [("warm", 10, 1), ("cold", 4, 1)] {
            cache.put(
                root.join(name),
                DirSize {
                    bytes,
                    files,
                    partial: false,
                },
                at,
            );
        }

        // All children are ready. The parent reads only its own listing, including direct files.
        let sum = |cache: &SharedSizes| {
            cache.size_for(&*fs, root, at, true, &cancel, || {
                panic!("the warm parent should not query the index")
            })
        };
        assert_eq!(
            sum(&cache),
            Some(DirSize {
                bytes: 16,
                files: 3,
                partial: false
            })
        );
        assert_eq!(fs.read_dir_calls(), 1);
        assert_eq!(sum(&cache).map(|size| size.bytes), Some(16));
        assert_eq!(fs.read_dir_calls(), 1);

        // A changed child and parent are recomputed, with the other subtree still skipped.
        cache.outdate_with_ancestors(&root.join("cold"));
        fs.add_entry(root, dir("cold", next));
        fs.add_file(&root.join("cold"), "data", 7);
        assert_eq!(sum(&cache).map(|size| size.bytes), Some(19));
        assert_eq!(fs.read_dir_calls(), 3);

        // A partial reading cannot be reused for a different parent total.
        let missing = root.join("missing");
        fs.add_entry(root, dir("missing", at));
        cache.put(
            missing.clone(),
            DirSize {
                bytes: 42,
                files: 3,
                partial: true,
            },
            at,
        );
        cache.outdate_with_ancestors(root);
        assert_eq!(
            sum(&cache),
            Some(DirSize {
                bytes: 19,
                files: 3,
                partial: true
            })
        );
        assert!(cache.reusable(&missing, at).is_none());
        assert!(cache.reusable(root, at).is_none());
        assert_eq!(fs.read_dir_calls(), 5);
    }

    #[test]
    #[expect(
        non_snake_case,
        reason = "test name identifies the function or feature under test"
    )]
    fn TestOutdateWithAncestors() {
        let shared = SharedSizes::default();
        let root = Path::new("root");
        let a = root.join("a");
        let b = a.join("b");
        let c = root.join("c");
        for p in [root, &a, &b, &c] {
            shared.put(
                p.to_owned(),
                DirSize {
                    bytes: 1,
                    files: 1,
                    partial: false,
                },
                None,
            );
        }
        shared.outdate_with_ancestors(&b);
        assert_eq!(shared.get(&a).map(|k| k.bytes), Some(1));
        let left = [root, &a, &b, &c].map(|p| shared.reusable(p, None).is_some());
        assert_eq!(left, [false, false, false, true]);
        assert_eq!(shared.reusable(&c, Some(SystemTime::now())), None);
    }
}
