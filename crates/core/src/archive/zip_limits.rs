//! Bounds for opening the ZIP directory and expanding its members.
//! Check footer counts before the ZIP reader reserves memory for its index.
use super::ArchiveError;
use std::io::{Read, Seek, SeekFrom};

const MAX_ENTRIES: u64 = 250_000;
const MAX_DIRECTORY: u64 = 64 << 20;
pub(super) const MAX_OUTPUT: u64 = 64 << 30;

pub(super) fn check_directory(count: u64, bytes: u64) -> Result<(), ArchiveError> {
    if count > MAX_ENTRIES || bytes > MAX_DIRECTORY {
        return Err(ArchiveError::ArchiveLimit);
    }
    Ok(())
}

fn field<const N: usize>(record: &[u8], offset: usize) -> Result<[u8; N], ArchiveError> {
    record
        .get(offset..)
        .and_then(|bytes| bytes.first_chunk())
        .copied()
        .ok_or(ArchiveError::ArchiveLimit)
}

fn check_end(reader: &mut (impl Read + Seek)) -> Result<u64, ArchiveError> {
    let bad = |error: std::io::Error| ArchiveError::NotZip {
        source: zip::result::ZipError::Io(error),
    };
    let size = reader.seek(SeekFrom::End(0)).map_err(bad)?;
    let len = size.min(65535 + 22 + 20);
    let tail_start = size - len;
    reader.seek(SeekFrom::Start(tail_start)).map_err(bad)?;
    let mut tail = vec![0; len as usize];
    reader.read_exact(&mut tail).map_err(bad)?;
    for (i, end) in tail.windows(22).enumerate() {
        if &end[..4] != b"PK\x05\x06" {
            continue;
        }
        let count = u16::from_le_bytes(field(end, 10)?);
        let bytes = u32::from_le_bytes(field(end, 12)?);
        let locator = i
            .checked_sub(20)
            .map(|pos| &tail[pos..i])
            .filter(|l| &l[..4] == b"PK\x06\x07");
        if let Some(locator) = locator {
            let at = u64::from_le_bytes(field(locator, 8)?);
            reader.seek(SeekFrom::Start(at)).map_err(bad)?;
            let mut end64 = [0; 56];
            reader.read_exact(&mut end64).map_err(bad)?;
            if &end64[..4] != b"PK\x06\x06" {
                return Err(ArchiveError::ArchiveLimit);
            }
            let record_size = u64::from_le_bytes(field(&end64, 4)?);
            if !(44..=MAX_DIRECTORY).contains(&record_size)
                || at.checked_add(12).and_then(|n| n.checked_add(record_size))
                    != Some(tail_start + i as u64 - 20)
            {
                return Err(ArchiveError::ArchiveLimit);
            }
            check_directory(
                u64::from_le_bytes(field(&end64, 32)?),
                u64::from_le_bytes(field(&end64, 40)?),
            )?;
        }
        // Classic fields may still be read when a ZIP64 candidate is invalid.
        if bytes != u32::MAX || locator.is_none() {
            check_directory(count.into(), bytes.into())?;
        }
    }
    reader.rewind().map_err(bad)?;
    Ok(size)
}

pub(super) fn charge(
    total: &mut u64,
    bytes: u64,
    compressed: u64,
    limit: u64,
) -> Result<(), ArchiveError> {
    // The allowance covers small and legitimately very compressible members.
    if bytes > compressed.saturating_mul(1024).saturating_add(64 << 20) {
        return Err(ArchiveError::ArchiveLimit);
    }
    *total = total
        .checked_add(bytes)
        .filter(|sum| *sum <= limit)
        .ok_or(ArchiveError::ArchiveLimit)?;
    Ok(())
}

// Directory size fields may be inconsistent. Also bound actual metadata I/O before the
// decoder has accepted the directory, including repeated scans for a valid end record.
struct DirectoryReader<'a, R> {
    source: &'a mut R,
    remaining: u64,
}
impl<R: Seek> Seek for DirectoryReader<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.source.seek(pos)
    }
}
impl<R: Read> Read for DirectoryReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            return Err(std::io::Error::other("ZIP directory read limit"));
        }
        let len = buf.len().min(self.remaining as usize);
        let n = self.source.read(&mut buf[..len])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

pub(super) fn open<R: Read + Seek>(
    mut source: R,
) -> Result<(zip::ZipArchive<R>, u64), ArchiveError> {
    let size = check_end(&mut source)?;
    let mut budget = DirectoryReader {
        source: &mut source,
        remaining: 2 * MAX_DIRECTORY,
    };
    let metadata = zip::ZipArchive::new(&mut budget)
        .map(|archive| archive.metadata())
        .map_err(|source| {
            if budget.remaining == 0 {
                ArchiveError::ArchiveLimit
            } else {
                ArchiveError::NotZip { source }
            }
        })?;
    check_directory(metadata.len() as u64, 0)?;
    // SAFETY: this is the same reader from which we just obtained the metadata. The
    // temporary wrapper limits reads without changing the bytes or their offsets.
    Ok((
        unsafe { zip::ZipArchive::unsafe_new_with_metadata(source, metadata) },
        size,
    ))
}
