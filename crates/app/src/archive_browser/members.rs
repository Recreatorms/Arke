//! Materialize only the selected siblings. Clipboard paths and files handed to another
//! application must remain valid after the archive tab closes.
use super::{ArchiveKind, AtomicBool, Ordering, PathBuf, Services, archive};

use std::sync::Arc;
use tempfile::TempDir;

#[derive(Default)]
pub(super) struct Retained(pub Arc<parking_lot::Mutex<Vec<TempDir>>>);
impl gpui::Global for Retained {}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Open,
    Copy,
    Extract,
    Drag,
}
pub(super) enum Materialized {
    Message(String),
    Nested(PathBuf),
    Copied(u32),
    Staged(TempDir, Vec<PathBuf>),
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err(archive::ArchiveError::Cancelled.to_string())
    } else {
        Ok(())
    }
}

fn io_error(e: std::io::Error) -> String {
    e.to_string()
}

pub(super) fn run(
    location: &super::Location,
    services: &Services,
    selection: archive::ArchiveSelection,
    action: Action,
    dest: Option<PathBuf>,
    cancel: &AtomicBool,
    retained: &parking_lot::Mutex<Vec<TempDir>>,
) -> Result<Materialized, String> {
    check(cancel)?;
    let path = &location.archive;
    let kind = location.kind;
    let shell = services.shell.as_ref();
    let remote = arke_core::remote::is_remote(path);
    let temp = if dest.is_none() {
        Some(
            tempfile::Builder::new()
                .prefix("arke-member-")
                .tempdir()
                .map_err(io_error)?,
        )
    } else {
        None
    };
    let directory = dest
        .as_deref()
        .or_else(|| temp.as_ref().map(TempDir::path))
        .ok_or_else(|| std::io::ErrorKind::InvalidInput.to_string())?;
    let opts = archive::ExtractOptions {
        selection: Some(&selection),
        max_zip_output: (kind == ArchiveKind::Zip)
            .then(|| super::zip_output_budget(shell, directory, temp.is_some())),
        cancel,
        progress: &|_| {},
        decode_legacy: &|raw| shell.decode_ansi(raw),
        password: None,
        workers: 1,
    };
    let result = if remote {
        let reader = services.fs.open(path).map_err(io_error)?;
        archive::extract_reader(reader, directory, kind, &opts)
    } else {
        archive::extract(path, directory, kind, &opts)
    }
    .map_err(|e| e.to_string())?;
    check(cancel)?;
    let count = result.files as usize;
    let mut message = tn!("extract.done", count).into_owned();
    if result.skipped_existing > 0 {
        message.push_str(&tn!(
            "extract.skipped_existing",
            result.skipped_existing as usize
        ));
    }
    if result.skipped_unsafe > 0 {
        message.push_str(&tn!(
            "extract.skipped_unsafe",
            result.skipped_unsafe as usize
        ));
    }
    let Some(temp) = temp else {
        return Ok(Materialized::Message(message));
    };
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(temp.path()).map_err(io_error)? {
        paths.push(entry.map_err(io_error)?.path());
    }
    if paths.is_empty() || result.skipped_unsafe > 0 || result.skipped_existing > 0 {
        return Err(message);
    }
    #[cfg(windows)]
    if remote || shell.is_blocked(path) {
        mark_internet_files(&paths, cancel)?;
    }
    check(cancel)?;
    let outcome = match action {
        Action::Open => {
            let [item] = paths.as_slice() else {
                return Err(message);
            };
            if super::kind(item).is_some() {
                Materialized::Nested(item.clone())
            } else {
                if shell.opens_with_arke(item) {
                    return Err(crate::shell::ShellError::OpensWithArke.to_string());
                }
                shell.open(item, None).map_err(|e| e.to_string())?;
                Materialized::Message(String::new())
            }
        }
        Action::Copy => {
            let seq = shell
                .set_clipboard_files(&crate::shell::ClipboardFiles { paths, cut: false })
                .map_err(|e| e.to_string())?;
            Materialized::Copied(seq)
        }
        Action::Drag => return Ok(Materialized::Staged(temp, paths)),
        Action::Extract => unreachable!(),
    };
    retained.lock().push(temp);
    Ok(outcome)
}

#[cfg(windows)]
fn mark_internet_files(paths: &[PathBuf], cancel: &AtomicBool) -> Result<(), String> {
    let mut pending = paths.to_vec();
    while let Some(path) = pending.pop() {
        check(cancel)?;
        if path.is_dir() {
            for entry in std::fs::read_dir(path).map_err(io_error)? {
                pending.push(entry.map_err(io_error)?.path());
            }
        } else {
            let mut stream = path.into_os_string();
            stream.push(":Zone.Identifier");
            std::fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").map_err(io_error)?;
        }
    }
    Ok(())
}
