"""Offline tests for preview packaging. All inputs are synthetic."""

import importlib.util
from io import BytesIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import tomllib
import unittest
from unittest.mock import patch
import warnings
from zipfile import ZipFile

SPEC = importlib.util.spec_from_file_location("preview", Path(__file__).resolve().parents[1] / "package_preview.py")
p = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(p)

REV = "a" * 40
ID = b"MZ test VODKA-BUILD-ID:aaaaaaaaaaaa-20261224000000;"
SIDE = {f"shader-replace/{i:016x}.compute.dxil": str(i).encode() for i in range(184)}


def fixture():
    return {
        **dict.fromkeys(p.BASE, b"fixture"),
        **SIDE,
        "vodka.exe": ID,
        "vodka-launcher.exe": ID + b" local.1 Local preview builds have no update channel",
        "CHANGELOG.md": b"# Changelog\n\n## 0.9.3 - Local performance preview\n",
    }


def source(files, duplicate=False):
    buf = BytesIO()
    with ZipFile(buf, "w") as z:
        for key, value in files.items():
            z.writestr(key, value)
        if duplicate:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", UserWarning)
                z.writestr("LICENSE", b"duplicate")
    b = buf.getvalue()
    return b, f"{p.digest(b)}  vodka-win64.zip\n"


class PreviewTests(unittest.TestCase):
    def setUp(self):
        ref = patch.object(p, "SHADER_SET", p.digest(p.checksums(SIDE)))
        ref.start()
        self.addCleanup(ref.stop)

    def test_input_and_reproducible_portable_archive(self):
        data, key = p.verify_input(*source(fixture()), REV)
        self.assertEqual(key, "aaaaaaaaaaaa-20261224000000")
        output = p.supplement(data, p.ROOT)
        first = p.archive(output)
        self.assertEqual(first, p.archive(dict(reversed(list(output.items())))))
        with ZipFile(BytesIO(first)) as z:
            self.assertEqual(z.read("SHA256SUMS.txt"), p.checksums(output))
            self.assertEqual(z.read("vodka-portable.txt"), p.MARKER)
            self.assertFalse(any(n.startswith("profiles/") for n in z.namelist()))
            self.assertEqual(len(z.namelist()), 208)
            self.assertIn(b"0.9.3-local.1", z.read("Start here.txt"))

    def test_launcher_and_core_version_alignment(self):
        def read(key):
            return (p.ROOT / key).read_text(encoding="utf-8")

        for name, manifest, lock in (
            ("larp", "apps/larp/Cargo.toml", "Cargo.lock"),
            ("larp-launcher", "launcher/src-tauri/Cargo.toml", "launcher/src-tauri/Cargo.lock"),
        ):
            self.assertEqual(tomllib.loads(read(manifest))["package"]["version"], "0.9.3")
            packages = tomllib.loads(read(lock))["package"]
            self.assertEqual([item["version"] for item in packages if item["name"] == name], ["0.9.3"])
        for path in ("launcher/package.json", "launcher/src-tauri/tauri.conf.json"):
            self.assertEqual(json.loads(read(path))["version"], "0.9.3")
        self.assertEqual(p.NAME, "VODKA-0.9.3-local.1-win64.zip")
        self.assertTrue(read("CHANGELOG.md").split("## ", 1)[1].startswith("0.9.3 "))

    def test_previous_release_cannot_be_relabeled(self):
        files = {**fixture(), "CHANGELOG.md": b"# Changelog\n\n## 0.9.2 - Previous build\n"}
        with self.assertRaisesRegex(ValueError, "version"):
            p.verify_input(*source(files), REV)

    def test_original_or_mixed_launchers_rejected(self):
        for other in (ID, ID + ID, b"not a launcher", fixture()["vodka-launcher.exe"].replace(b"2026", b"2027")):
            with self.subTest(other=other), self.assertRaises(ValueError):
                p.verify_input(*source({**fixture(), "vodka-launcher.exe": other}), REV)
        with self.assertRaisesRegex(ValueError, "Build IDs"):
            p.verify_input(*source(fixture()), "b" * 40)

    def test_wrong_or_changed_sidecars_rejected(self):
        data = fixture()
        key = next(iter(SIDE))
        data[key] = b"wrong compiler"
        with self.assertRaisesRegex(ValueError, "Shader contents"):
            p.verify_input(*source(data), REV)
        del data[key]
        with self.assertRaisesRegex(ValueError, "incomplete"):
            p.verify_input(*source(data), REV)

    def test_no_extra_data_or_traversal(self):
        for key in ("launcher-config.json", "game.sav", "mods/private.dll", "../LICENSE", "licenses/copy.txt"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                p.verify_input(*source({**fixture(), key: b"never include"}), REV)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            p.verify_input(*source(fixture(), duplicate=True), REV)
        with self.assertRaisesRegex(ValueError, "SHA256SUMS"):
            p.verify_input(source(fixture())[0], "wrong", REV)

    def test_refuses_local_path_in_input(self):
        with patch.object(p.Path, "home", return_value=Path("/temporary/home")):
            local = str(Path.home()).replace("\\", "/").encode("utf-16-le")
            with self.assertRaisesRegex(ValueError, "Local user path"):
                p.supplement({**fixture(), "README.md": local}, p.ROOT)

    def test_never_overwrites_an_existing_destination(self):
        with TemporaryDirectory() as tmp:
            out = Path(tmp) / "result.zip"
            p.write_new(out, b"original")
            with self.assertRaises(FileExistsError):
                p.write_new(out, b"changed")
            self.assertEqual(out.read_bytes(), b"original")
            with self.assertRaises(ValueError):
                p.write_new(out.with_suffix(".exe"), b"wrong type")


if __name__ == "__main__":
    unittest.main()
