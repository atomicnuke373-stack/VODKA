//! Bound ZIP metadata before the decoder builds its index. Check every
//! entry, including documents, without ever extracting to a member name.
//! We accept ordinary single-volume store/deflate archives. ZIP64 and
//! self-extracting packages are outside the size and trust envelope.
use super::{MAX_EXPANDED, MAX_FILE, MAX_FILES, Names, Staged, keep, safe_path, stage};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

struct Member {
    name: String,
    size: u64,
    packed: u64,
    save: bool,
}

fn u16_at(b: &[u8], i: usize) -> usize {
    usize::from(u16::from_le_bytes([b[i], b[i + 1]]))
}

fn u32_at(b: &[u8], i: usize) -> u64 {
    u64::from(u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]))
}

fn directory(file: &mut File) -> Result<Vec<Member>> {
    let len = file.metadata()?.len();
    ensure!((22..=MAX_FILE).contains(&len), "Invalid ZIP length.");
    let mut tail = vec![0; len.min(22 + u16::MAX as u64) as usize];
    let start = len - tail.len() as u64;
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut tail)?;
    let pos = tail
        .windows(4)
        .rposition(|p| p == b"PK\x05\x06")
        .context("Missing ZIP directory.")?;
    let end = &tail[pos..];
    ensure!(
        end.len() >= 22 && 22 + u16_at(end, 20) == end.len(),
        "Incomplete ZIP directory."
    );
    let count = u16_at(end, 10);
    let size = u32_at(end, 12);
    let offset = u32_at(end, 16);
    ensure!(
        u32_at(end, 4) == 0 && count == u16_at(end, 8),
        "Split archives are not supported."
    );
    ensure!(
        (1..=MAX_FILES).contains(&count)
            && size <= 8 * 1024 * 1024
            && offset + size == start + pos as u64,
        "Excessive or inconsistent ZIP directory."
    );
    file.seek(SeekFrom::Start(offset))?;
    let mut table = vec![0; size as usize];
    file.read_exact(&mut table)?;
    ensure!(
        table.len() < 20 || !table[table.len() - 20..].starts_with(b"PK\x06\x07"),
        "Choose a standard ZIP instead of ZIP64."
    );
    let mut data = table.as_slice();
    let mut names = Names::default();
    let mut members = Vec::with_capacity(count);
    let mut expanded = 0;
    let mut local = Vec::with_capacity(count);
    for _ in 0..count {
        ensure!(
            data.len() >= 46 && data.starts_with(b"PK\x01\x02"),
            "Damaged ZIP entry."
        );
        let flags = u16_at(data, 8);
        let method = u16_at(data, 10);
        ensure!(
            flags & !(0x800 | 0x0e) == 0 && matches!(method, 0 | 8) && u16_at(data, 34) == 0,
            "Choose an unencrypted store or deflate ZIP."
        );
        let packed = u32_at(data, 20);
        let size = u32_at(data, 24);
        let width = u16_at(data, 28);
        let next = 46 + width + u16_at(data, 30) + u16_at(data, 32);
        ensure!(
            (1..=513).contains(&width) && next <= data.len(),
            "Invalid ZIP file name."
        );
        let raw = std::str::from_utf8(&data[46..46 + width])
            .context("Use UTF-8 file names in the ZIP.")?;
        let directory = raw.ends_with(['/', '\\']);
        let name = safe_path(raw.strip_suffix(['/', '\\']).unwrap_or(raw))?;
        names.add(&name, directory)?;
        let attrs = u32_at(data, 38);
        let unix = (attrs >> 16) & 0o170000;
        ensure!(
            attrs & (0x400 | 8) == 0
                && (directory || attrs & 0x10 == 0)
                && (unix == 0 || unix == if directory { 0o040000 } else { 0o100000 }),
            "Links, devices and special files cannot be installed."
        );
        expanded += size;
        ensure!(
            size <= MAX_FILE
                && expanded <= MAX_EXPANDED
                && packed <= offset
                && (!directory || size == 0)
                && (method != 0 || size == packed),
            "Oversized or inconsistent mod archive."
        );
        let keep = !directory && keep(&name)?;
        if keep {
            ensure!(
                !super::is_entry(super::leaf(&name)) || size != 0,
                "An empty mod entry cannot be installed."
            );
        }

        // Also bind the raw local name to the directory entry. Some ZIP
        // writers place sizes in a trailing descriptor, so we always cap
        // actual output with the separately checked central size.
        let at = u32_at(data, 42);
        ensure!(
            at + 30 + width as u64 <= offset,
            "Invalid ZIP file position."
        );
        file.seek(SeekFrom::Start(at))?;
        let mut header = [0; 30];
        file.read_exact(&mut header)?;
        ensure!(
            header.starts_with(b"PK\x03\x04")
                && u16_at(&header, 6) == flags
                && u16_at(&header, 8) == method
                && u16_at(&header, 26) == width,
            "The ZIP headers disagree."
        );
        let mut original = vec![0; width];
        file.read_exact(&mut original)?;
        ensure!(original == raw.as_bytes(), "Conflicting ZIP file names.");
        let after = at + 30 + width as u64 + u16_at(&header, 28) as u64 + packed;
        local.push((at, after));
        members.push(Member {
            name,
            size,
            packed,
            save: keep,
        });
        data = &data[next..];
    }
    ensure!(data.is_empty(), "Unexpected ZIP directory contents.");
    local.sort_unstable();
    ensure!(
        local[0].0 == 0
            && local.last().is_some_and(|i| i.1 <= offset)
            && local.windows(2).all(|pair| pair[0].1 <= pair[1].0),
        "Overlapping entries or an executable ZIP prefix."
    );
    Ok(members)
}

pub(super) fn unzip(mut input: File, scratch: &Path) -> Result<Vec<Staged>> {
    let members = directory(&mut input)?;
    input.rewind()?;
    let mut zip = zip::ZipArchive::new(input).context("Opening the mod archive")?;
    ensure!(
        zip.len() == members.len(),
        "The archive contains conflicting entries."
    );
    let mut files = Vec::new();
    for (i, member) in members.into_iter().enumerate() {
        let entry = zip.by_index(i).context("Reading a ZIP member")?;
        let raw = entry.name();
        let name = raw
            .strip_suffix(['/', '\\'])
            .unwrap_or(raw)
            .replace('\\', "/");
        ensure!(
            !entry.encrypted()
                && !entry.is_symlink()
                && name == member.name
                && member.size == entry.size()
                && member.packed == entry.compressed_size(),
            "The ZIP metadata changed during inspection."
        );
        if member.save {
            files.push(stage(scratch, member.name, i, member.size, entry)?);
        }
    }
    Ok(files)
}
