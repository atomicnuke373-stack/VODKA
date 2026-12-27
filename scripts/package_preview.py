"""Assemble the local Windows preview from a fresh build-release.ps1 ZIP.

Run with python -I -B scripts/package_preview.py. No installed copy is read.
The checks detect build and file mix-ups. They do not authenticate a publisher.
"""

import argparse
import json
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import re
import subprocess
from zipfile import BadZipFile, ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parents[1]
VERSION = json.loads((ROOT / "launcher/package.json").read_text(encoding="utf-8"))["version"]
if not re.fullmatch(r"\d+\.\d+\.\d+", VERSION):
    raise ValueError("Invalid launcher version.")
NAME = f"VODKA-{VERSION}-local.1-win64.zip"
BASE = {
    "vodka.exe", "vodka-launcher.exe", "README.md", "LICENSE", "CHANGELOG.md",
    "linux/README.md", "linux/common.sh", "linux/run.sh", "linux/setup.sh",
    "scripts/get-runtimes.ps1", "licenses/Archivo-OFL.txt", "licenses/D3D12MA-LICENSE.txt",
    "licenses/D3D12MA-NOTICES.txt", "licenses/NIS-LICENSE.txt", "licenses/VI-Ultrawide-CREDITS.txt",
}
GUIDES = (
    "docs/development/continuation-map.md", "docs/development/local-preview.md",
    "docs/development/release-history.md", "launcher/src-tauri/SAVES.md",
    "scripts/frame_report.py", "scripts/inspect-memory.ps1",
)
# Digest of sorted SHA-256 lines for the 184 v0.9.2 sidecars. Review translation
# changes and compiler differences before changing the reference.
SHADER_SET = "cb41f793bfd500b26b7d3b80128c248b8a85d97ea50019f0fd7cde78f68499fe"
SHADER = re.compile(
    r"shader-replace/(?:nvidia-od/)?[0-9a-f]{16}\.(?:compute|pixel)\.(?:dxil|cbvs|interface|srvs|tsrvs|tuavs|views)"
)
MARKER = b"Independent performance preview. Keep this folder separate from existing installations.\r\n"


def digest(data):
    return sha256(data).hexdigest()


def checksums(files):
    return "".join(f"{digest(data)}  {key}\n" for key, data in sorted(files.items())).encode()


def verify_pair(files, revision):
    ids = []
    for key in ("vodka.exe", "vodka-launcher.exe"):
        matches = re.findall(rb"VODKA-BUILD-ID:([0-9a-f]{12}-[0-9]{14});", files[key])
        if not files[key].startswith(b"MZ") or len(matches) != 1:
            raise ValueError(f"Missing or ambiguous build ID in {key}")
        ids.append(matches[0].decode())
    if ids[0] != ids[1] or not ids[0].startswith(revision[:12] + "-"):
        raise ValueError("Build IDs differ or the checkout changed. Rebuild both programs.")
    launcher = files["vodka-launcher.exe"]
    if b"local.1" not in launcher or b"Local preview builds have no update channel" not in launcher:
        raise ValueError("Rebuild with VODKA_LOCAL_PREVIEW=1 before packaging.")
    heading = re.search(rb"^##\s+(\S+)", files["CHANGELOG.md"], re.MULTILINE)
    if not heading or heading[1] != VERSION.encode("ascii"):
        raise ValueError("The build version does not match the launcher. Rebuild before packaging.")
    return ids[0]


def verify_input(raw, rows, revision):
    if rows.strip().split() != [digest(raw), "vodka-win64.zip"]:
        raise ValueError("SHA256SUMS.txt does not match the Windows build.")
    with ZipFile(BytesIO(raw)) as source:
        entries = source.infolist()
        names = {item.filename for item in entries}
        if len(names) != len(entries) or not BASE <= names:
            raise ValueError("Missing or duplicate Windows build files.")
        extra = names - BASE
        if len(extra) != 184 or any(not SHADER.fullmatch(k) for k in extra):
            raise ValueError("Unexpected file or incomplete shader set.")
        if sum(f.file_size for f in entries) > 256 * 1024 ** 2:
            raise ValueError("Unexpected Windows build size.")
        if any(item.filename != item.orig_filename or item.file_size <= 0 for item in entries):
            raise ValueError("Invalid ZIP entry.")
        files = {key: source.read(key) for key in names}
    shaders = checksums({name: files[name] for name in extra})
    if digest(shaders) != SHADER_SET:
        raise ValueError("Shader contents differ from 0.9.2. Check DXC and use fresh shader output.")
    return files, verify_pair(files, revision)


def supplement(files, root):
    def read(key):
        path = root / key
        if path.resolve() != path or not path.is_file():
            raise ValueError(f"Missing or redirected file {key}")
        return path.read_bytes()

    out = files.copy()
    for name in GUIDES:
        out[name] = read(name)
    out["vodka-portable.txt"] = MARKER
    guide = read("docs/development/preview-start.txt").decode("utf-8-sig")
    out["Start here.txt"] = guide.replace("\r\n", "\n").replace("\n", "\r\n").encode("utf-8-sig")
    home = str(Path.home())
    if len(home) > 3:
        paths = {home, home.replace("\\", "/"), home.replace("\\", "\\\\")}
        patterns = [p.encode(enc).lower() for p in paths for enc in ("utf-8", "utf-16-le")]
        for key, value in out.items():
            data = value.lower()
            if any(pattern in data for pattern in patterns):
                raise ValueError(f"Local user path in {key}. Review the inputs.")
    return out


def archive(files):
    buf = BytesIO()
    expected = {**files, "SHA256SUMS.txt": checksums(files)}
    with ZipFile(buf, "w") as target:
        for key in [*sorted(files), "SHA256SUMS.txt"]:
            info = ZipInfo(key, date_time=(2026, 12, 24, 0, 0, 0))
            info.create_system = 3
            info.external_attr = (0o100755 if key.endswith((".exe", ".sh")) else 0o100644) << 16
            target.writestr(info, expected[key], compress_type=ZIP_DEFLATED, compresslevel=4)
    with ZipFile(buf) as check:
        if len(check.namelist()) != len(expected) or any(check.read(k) != v for k, v in expected.items()):
            raise ValueError("Portable ZIP read-back failed.")
    return buf.getvalue()


def write_new(output, data):
    if output.suffix.lower() != ".zip":
        raise ValueError("Use a new .zip file for the preview.")
    with output.open("xb") as f:
        f.write(data)
    if digest(output.read_bytes()) != digest(data):
        raise OSError("Preview ZIP changed after it was written.")


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--dist", type=Path, default=ROOT / "dist", help="Fresh build-release.ps1 output")
    args.add_argument("--output", type=Path, help="New ZIP path. Existing files are never replaced.")
    opts = args.parse_args()
    out = opts.output or opts.dist / NAME
    revision = subprocess.check_output(["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT, text=True).strip()
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Unknown source revision.")
    raw = (opts.dist / "vodka-win64.zip").read_bytes()
    rows = (opts.dist / "SHA256SUMS.txt").read_text(encoding="utf-8-sig")
    files, build = verify_input(raw, rows, revision)
    result = archive(supplement(files, ROOT))
    write_new(out, result)
    print(f"Portable preview {build}\n{digest(result)}  {out}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, BadZipFile, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Preview packaging stopped. {error}") from error
