//! Inspect downloaded DLLs as data. Never load them into the launcher.
//! The real vise_plugin_init export check follows the approach in
//! Ememas07/tequila launcher/src-tauri/src/mods/pe.rs (GPL-3.0).
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

fn read<const N: usize>(f: &mut File, offset: u64) -> Result<[u8; N]> {
    f.seek(SeekFrom::Start(offset))?;
    let mut bytes = [0; N];
    f.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn word(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn dword(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

struct Section {
    rva: u32,
    bytes: u32,
    offset: u32,
    executable: bool,
}

fn locate(sections: &[Section], rva: u32, len: u32, code: bool) -> Result<u64> {
    let mut positions = sections
        .iter()
        .filter(|s| !code || s.executable)
        .filter_map(|s| {
            let at = rva.checked_sub(s.rva)?;
            (at.checked_add(len)? <= s.bytes).then_some(u64::from(s.offset) + u64::from(at))
        });
    let pos = positions.next().context("Invalid PE section reference.")?;
    ensure!(
        positions.next().is_none(),
        "Ambiguous PE section reference."
    );
    Ok(pos)
}

pub(super) fn inspect(path: &Path) -> Result<bool> {
    let f = &mut File::open(path)?;
    let len = f.metadata()?.len();
    let dos = read::<64>(f, 0)?;
    let pe = u64::from(dword(&dos, 60));
    ensure!(
        dos.starts_with(b"MZ") && pe >= 64 && pe + 24 <= len,
        "Expected a Windows x64 mod library."
    );
    let header = read::<24>(f, pe)?;
    let count = word(&header, 6);
    let width = word(&header, 20);
    ensure!(
        header.starts_with(b"PE\0\0")
            && word(&header, 4) == 0x8664
            && word(&header, 22) & 0x2002 == 0x2002
            && (1..=96).contains(&count)
            && width >= 112,
        "Expected a Windows x64 DLL or ASI."
    );
    let optional = read::<112>(f, pe + 24)?;
    let table = pe + 24 + u64::from(width);
    let end = table + u64::from(count) * 40;
    let directories = dword(&optional, 108);
    ensure!(
        word(&optional, 0) == 0x20b && end <= len && directories <= u32::from(width - 112) / 8,
        "Invalid PE32+ header."
    );
    let mut sections = Vec::with_capacity(count as usize);
    for i in 0..count {
        let row = read::<40>(f, table + u64::from(i) * 40)?;
        let section = Section {
            rva: dword(&row, 12),
            bytes: dword(&row, 16),
            offset: dword(&row, 20),
            executable: dword(&row, 36) & 0x2000_0000 != 0,
        };
        if section.bytes != 0 {
            ensure!(
                u64::from(section.offset) >= end
                    && u64::from(section.offset) + u64::from(section.bytes) <= len
                    && section.rva.checked_add(section.bytes).is_some(),
                "Invalid PE section bounds."
            );
            sections.push(section);
        }
    }
    ensure!(
        sections.iter().any(|s| s.executable),
        "The mod library contains no code."
    );
    if directories == 0 {
        return Ok(false);
    }
    let export = read::<8>(f, pe + 24 + 112)?;
    let start = dword(&export, 0);
    let size = dword(&export, 4);
    if start == 0 || size == 0 {
        return Ok(false);
    }
    let limit = start
        .checked_add(size)
        .context("Invalid PE export bounds.")?;
    ensure!(size >= 40, "Incomplete PE export directory.");
    let dir = read::<40>(f, locate(&sections, start, 40, false)?)?;
    let slots = dword(&dir, 20);
    let names = dword(&dir, 24);
    if names == 0 {
        return Ok(false);
    }
    ensure!(
        (1..=65536).contains(&slots) && names <= 65536,
        "Invalid PE export count."
    );
    let values = locate(&sections, dword(&dir, 28), slots * 4, false)?;
    let pointers = locate(&sections, dword(&dir, 32), names * 4, false)?;
    let ordinals = locate(&sections, dword(&dir, 36), names * 2, false)?;

    // PE names are sorted. A string in a resource, import or forwarded
    // export does not identify a VISE entry point.
    const SYMBOL: &[u8] = b"vise_plugin_init\0";
    let (mut lo, mut hi) = (0, u64::from(names));
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let address = u32::from_le_bytes(read(f, pointers + 4 * mid)?);
        f.seek(SeekFrom::Start(locate(&sections, address, 1, false)?))?;
        let mut name = Vec::with_capacity(SYMBOL.len());
        (&mut *f).take(SYMBOL.len() as u64).read_to_end(&mut name)?;
        match name.as_slice().cmp(SYMBOL) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                locate(&sections, address, SYMBOL.len() as u32, false)?;
                let ordinal = u16::from_le_bytes(read(f, ordinals + 2 * mid)?);
                ensure!(u32::from(ordinal) < slots, "Invalid PE export ordinal.");
                let handler = u32::from_le_bytes(read(f, values + u64::from(ordinal) * 4)?);
                ensure!(
                    handler != 0 && !(start..limit).contains(&handler),
                    "The VISE plugin has no local initializer."
                );
                locate(&sections, handler, 1, true)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}
