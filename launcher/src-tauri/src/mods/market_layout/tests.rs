use super::*;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

// Minimal file-backed PE tables. No code is loaded, linked or run.
fn library(vise: bool) -> Vec<u8> {
    let mut bytes = vec![0; 0x600];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c] = 0x80;
    bytes[0x80..0x82].copy_from_slice(b"PE");
    for (i, n) in [
        (0x84, 0x8664u16),
        (0x86, 1),
        (0x94, 240),
        (0x96, 0x2002),
        (0x98, 0x20b),
    ] {
        bytes[i..i + 2].copy_from_slice(&n.to_le_bytes());
    }
    let section = 0x98 + 240;
    for (i, n) in [
        (section + 12, 0x1000u32),
        (section + 16, 0x400),
        (section + 20, 0x200),
        (section + 36, 0x6000_0020),
        (0x98 + 108, 16),
        (0x214, 1),
        (0x218, 1),
        (0x21c, 0x1040),
        (0x220, 0x1048),
        (0x224, 0x1050),
        (0x240, 0x1100),
        (0x248, 0x1060),
    ] {
        bytes[i..i + 4].copy_from_slice(&n.to_le_bytes());
    }
    // The same literal exists in the non-VISE fixture, outside an export.
    bytes[0x260..0x271].copy_from_slice(b"vise_plugin_init\0");
    if vise {
        bytes[0x108..0x10c].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[0x10c..0x110].copy_from_slice(&0x80u32.to_le_bytes());
    }
    bytes
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for (i, (name, bytes)) in entries.iter().enumerate() {
        let method = if i % 2 == 0 {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        w.start_file(
            *name,
            SimpleFileOptions::default().compression_method(method),
        )
        .unwrap();
        w.write_all(bytes).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn inspect(name: &str, bytes: &[u8], hint: Option<Area>) -> Result<Vec<(Area, String, Vec<u8>)>> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("download");
    fs::write(&input, bytes)?;
    let scratch = dir.path().join("stage");
    fs::create_dir(&scratch)?;
    let mut result = Vec::new();
    for p in unpack(&input, name, &scratch, hint)? {
        assert_eq!(p.source.parent(), Some(scratch.as_path()));
        assert_eq!(p.source.extension().unwrap(), "part");
        result.push((
            p.area,
            p.relative.to_str().unwrap().replace('\\', "/"),
            fs::read(p.source)?,
        ));
    }
    assert_eq!(fs::read(&input)?, bytes);
    Ok(result)
}

#[test]
fn native_and_vise_placement_uses_real_exports_and_explicit_folders() -> Result<()> {
    let dll = library(false);
    let plugin = library(true);
    for (name, bytes, hint, want) in [
        ("Example.dll", &dll, None, Area::Native),
        ("Example.ASI", &dll, None, Area::Native),
        ("Example.asi", &dll, Some(Area::Plugin), Area::Plugin),
        ("Example.asi", &plugin, None, Area::Plugin),
    ] {
        assert_eq!(
            inspect(name, bytes, hint)?,
            vec![(want, name.into(), bytes.to_vec())]
        );
    }
    let source = b"-- script text\n";
    assert_eq!(
        inspect("overlay.luau", source, None)?,
        vec![(Area::Script, "overlay.luau".into(), source.to_vec())]
    );
    let mixed = zip(&[
        ("README.md", b"notes"),
        ("Release/VODKA-win64/MODS/Fog.dll", &dll),
        ("Release/VODKA-win64/mods/Fog/atlas.dds", b"pixels"),
        ("Release/VODKA-win64/Plugins/Story.asi", &dll),
        ("Release/VODKA-win64/plugins/Story.ini", b"[Settings]"),
        ("Release/VODKA-win64/scripts/Clock.luau", source),
        ("Release/VODKA-win64/mods/Cards.asi", &plugin),
        ("Release/VODKA-win64/mods/Cards.toml", b"rows = 2"),
    ]);
    assert_eq!(
        inspect("Release.ZIP", &mixed, None)?,
        vec![
            (Area::Native, "Fog.dll".into(), dll.clone()),
            (Area::Native, "Fog/atlas.dds".into(), b"pixels".to_vec()),
            (Area::Plugin, "Story.asi".into(), dll),
            (Area::Plugin, "Story.ini".into(), b"[Settings]".to_vec()),
            (Area::Script, "Clock.luau".into(), source.to_vec()),
            (Area::Plugin, "Cards.asi".into(), plugin),
            (Area::Plugin, "Cards.toml".into(), b"rows = 2".to_vec()),
        ]
    );
    Ok(())
}

#[test]
fn wrapper_and_rootless_support_files_follow_their_module() -> Result<()> {
    let dll = library(false);
    for root in ["", "Release-1.0/", "vodka-win64/"] {
        let data = zip(&[
            (&format!("{root}Compass.ini"), b"ini"),
            (&format!("{root}Plugins/Compass.asi"), &dll),
            (&format!("{root}locales/en.json"), b"{}"),
        ]);
        let found = inspect("wrapper.zip", &data, None)?;
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|x| x.0 == Area::Plugin));
        assert_eq!(found[0].1, "Compass.ini");
        assert_eq!(found[2].1, "locales/en.json");
    }
    Ok(())
}

#[test]
fn no_programs_proxies_unsafe_names_or_ambiguous_layouts() {
    let dll = library(false);
    for rel in [
        "../escape.ini",
        "A/../../escape.ini",
        "A\\..\\escape.ini",
        "/file.ini",
        "A//file.ini",
        "C:\\settings.ini",
        "config.ini:extra",
        "NUL.json",
        "com².txt",
        "folder. /data.json",
        "config~1.ini",
        "test\u{202e}.ini",
        ".disabled/mod.asi",
        "runtime/file.ini",
        "xinput1_4.dll",
        "ViceHook.dll",
        "dinput8.dll",
        "version.dll",
        "nvngx_dlss.dll",
        "dxgi.dll",
        "setup.exe",
        "launch.cmd",
        "a.bat",
        "README.ps1",
        "file.reg",
        "file.js",
        "entry.lnk",
        "install.vbs",
        "another.zip",
        "more.7z",
        "scripts/second.asi",
        "mods/other/second.asi",
        "Variant-B/other.dll",
        "mods/example.ASI",
        "EXAMPLE.asi",
        "plugins/other.dll",
        "plugins/script.luau",
    ] {
        let archive = zip(&[("Example.asi", &dll), (rel, &dll)]);
        assert!(inspect("mod.zip", &archive, None).is_err(), "{rel}");
    }
    let ambiguous = zip(&[
        ("mods/a.dll", &dll),
        ("plugins/b.asi", &dll),
        ("foo.ini", b"?"),
    ]);
    assert!(inspect("a.zip", &ambiguous, None).is_err());
    let conflict = zip(&[("a.dll", &dll), ("a.ini", b"a"), ("A.INI/file.json", b"b")]);
    assert!(inspect("a.zip", &conflict, None).is_err());
    for name in [
        "archive.7z",
        "archive.rar",
        "thing.exe",
        "bad/thing.dll",
        "../mod.asi",
        "COM1.asi",
        "mod.dll.disabled",
        "user32.dll",
        "xinput1_4.dll",
        "bad.asi:src",
    ] {
        assert!(inspect(name, &dll, None).is_err(), "{name}");
    }
}

#[test]
fn incomplete_or_mislabeled_libraries_and_binary_scripts_fail() {
    let original = library(true);
    for (i, n) in [
        (0x84, 0x4c),
        (0x96, 0),
        (0x97, 0),
        (0x98, 0x0c),
        (0x250, 3),
        (0x241, 0x10),
    ] {
        let mut bytes = original.clone();
        bytes[i] = n;
        assert!(inspect("bad.asi", &bytes, None).is_err(), "byte {i}");
    }
    assert!(inspect("truncated.dll", &original[..512], None).is_err());
    assert!(inspect("script.luau", &original, None).is_err());
    assert!(inspect("script.luau", b"abc\0def", None).is_err());
    assert!(inspect("bad.zip", b"no archive", None).is_err());
    assert!(inspect("bad.asi", b"website", None).is_err());
    assert!(inspect("empty.zip", &zip(&[("File.ini", b"settings")]), None).is_err());
}

#[test]
fn duplicate_directory_records_and_header_or_crc_changes_fail_closed() {
    let original = zip(&[("a.luau", b"--x"), ("b.luau", b"--y")]);
    let mut dup = original.clone();
    let hits = dup
        .windows(6)
        .enumerate()
        .filter(|(_, v)| *v == b"b.luau")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    assert_eq!(hits.len(), 2);
    for i in hits {
        dup[i] = b'a';
    }
    assert!(inspect("test.zip", &dup, None).is_err());
    let central = original
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap();
    for (offset, value) in [
        (central + 8, 1),
        (central + 27, 0xff),
        (central + 39, 4),
        (central + 41, 0xa1),
        (30, b'g'),
        (36, 0xff),
        (original.len() - 12, 99),
    ] {
        let mut bytes = original.clone();
        bytes[offset] = value;
        assert!(inspect("test.zip", &bytes, None).is_err(), "byte {offset}");
    }
}

#[test]
fn a_used_staging_folder_is_never_modified() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("download");
    fs::write(&input, b"-- real text")?;
    let occupied = temp.path().join("item-0.part");
    fs::write(&occupied, b"unrelated file")?;
    assert!(unpack(&input, "raw.luau", temp.path(), None).is_err());
    assert_eq!(fs::read(occupied)?, b"unrelated file");
    Ok(())
}
