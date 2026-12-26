#!/usr/bin/env python3
"""Comprehensive image validation checks for Harness read_image (IMG-02).

Uses Pillow to generate real complete PNG/JPEG/GIF/WebP fixtures, temporary
workspaces and the `harness call read_image` CLI path. No network or user state
is touched.

    python3 scripts/e2e_image_validation.py --bin target/release/harness
"""
import argparse
import base64
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image

ap = argparse.ArgumentParser()
ap.add_argument("--bin", default="target/release/harness")
opts = ap.parse_args()
BIN = str(Path(opts.bin).resolve())
failed = []


def check(label, ok, detail=""):
    if not ok:
        failed.append(label)
    print("PASS" if ok else "FAIL", label, "|", detail, flush=True)


def make_png_rgb16(path: Path) -> bytes:
    img = Image.new("RGB", (16, 16), (0, 17, 0))
    img.save(path, format="PNG", optimize=True)
    data = path.read_bytes()
    # The reproduction's 81-byte 16x16 RGB PNG is produced by this solid color.
    return data


class Env:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.root = base / "ws"
        self.root.mkdir()
        self.cfg = base / "cfg.json"
        self.cfg.write_text(json.dumps({
            "data_dir": str(base / "data"),
            "freefall": {"enabled": False},
            "harness": {
                "base_url": "http://127.0.0.1:1/v1",
                "model": "fixture",
                "api_key": "fixture",
                "auto_discover_local": False,
                "request_timeout_secs": 5,
            },
        }))

    def call_image(self, path: str):
        p = subprocess.run(
            [BIN, "--config", str(self.cfg), "call", "read_image",
             "--args", json.dumps({"file_path": path}), "--raw"],
            cwd=self.root, capture_output=True, text=True, timeout=60,
        )
        raw = (p.stdout or p.stderr).strip()
        try:
            value = json.loads(raw)
        except ValueError:
            value = None
        return p, value, raw


env = Env()
ws = env.root

print("\n=== Positive image validation ===")
png = make_png_rgb16(ws / "valid.png")
check("fixture PNG is the 81-byte 16x16 RGB baseline", len(png) == 81 and Image.open(ws / "valid.png").size == (16, 16),
      f"bytes={len(png)}")

valid_cases = []
valid_cases.append(("valid.png", "image/png", "16x16", png))

Image.new("RGBA", (1, 1), (0, 0, 0, 0)).save(ws / "transparent.png", format="PNG")
valid_cases.append(("transparent.png", "image/png", "1x1", (ws / "transparent.png").read_bytes()))

Image.new("RGB", (1, 1), (255, 0, 0)).save(ws / "minimum.jpg", format="JPEG")
valid_cases.append(("minimum.jpg", "image/jpeg", "1x1", (ws / "minimum.jpg").read_bytes()))

img = Image.new("RGB", (32, 24), (10, 120, 200))
img.save(ws / "sample.jpg", format="JPEG", quality=85)
valid_cases.append(("sample.jpg", "image/jpeg", "32x24", (ws / "sample.jpg").read_bytes()))
img.save(ws / "progressive.jpg", format="JPEG", progressive=True, quality=80)
valid_cases.append(("progressive.jpg", "image/jpeg", "32x24", (ws / "progressive.jpg").read_bytes()))

img.save(ws / "sample.gif", format="GIF")
valid_cases.append(("sample.gif", "image/gif", "32x24", (ws / "sample.gif").read_bytes()))

img.save(ws / "sample-lossy.webp", format="WEBP", lossless=False)
valid_cases.append(("sample-lossy.webp", "image/webp", "32x24", (ws / "sample-lossy.webp").read_bytes()))
img.save(ws / "sample-lossless.webp", format="WEBP", lossless=True)
valid_cases.append(("sample-lossless.webp", "image/webp", "32x24", (ws / "sample-lossless.webp").read_bytes()))

frames = [Image.new("RGB", (4, 4), (i * 60, 20, 30)) for i in range(3)]
frames[0].save(ws / "animated.gif", save_all=True, append_images=frames[1:], duration=50, loop=0)
valid_cases.append(("animated.gif", "image/gif", "4x4", (ws / "animated.gif").read_bytes()))

try:
    frames[0].save(ws / "animated.webp", format="WEBP", save_all=True,
                   append_images=frames[1:], duration=50, loop=0)
    valid_cases.append(("animated.webp", "image/webp", "4x4", (ws / "animated.webp").read_bytes()))
except Exception as exc:
    print("SKIP animated WebP generation not supported by Pillow:", exc)

# Unicode and space-containing paths.
(ws / "dir with spaces").mkdir()
unicode_path = "dir with spaces/图像 ✓.png"
(ws / unicode_path).write_bytes(png)
valid_cases.append((unicode_path, "image/png", "16x16", png))

Image.new("RGB", (256, 256), (1, 2, 3)).save(ws / "within-limit.png", format="PNG")
valid_cases.append(("within-limit.png", "image/png", "256x256", (ws / "within-limit.png").read_bytes()))

for name, mime, dims, expected in valid_cases:
    p, value, raw = env.call_image(name)
    text = ""
    image_part = None
    if value and isinstance(value.get("content"), list):
        for part in value["content"]:
            if part.get("type") == "text":
                text += part.get("text", "")
            if part.get("type") == "image":
                image_part = part
    ok = (p.returncode == 0 and image_part is not None and image_part.get("mimeType") == mime
          and image_part.get("data") == base64.b64encode(expected).decode()
          and mime in text and dims in text)
    check(f"positive {name} ({mime} {dims})", ok,
          f"exit={p.returncode} mime={image_part.get('mimeType') if image_part else None} text={text[:90]!r}")

print("\n=== Negative image validation ===")
# Original IMG-02 regression: retain only first 33 bytes of the valid PNG.
(ws / "truncated.png").write_bytes(png[:33])
cases = []

def expect_error(name, code_set, label):
    p, value, raw = env.call_image(name)
    has_image = bool(value and isinstance(value.get("content"), list)
                     and any(part.get("type") == "image" for part in value["content"]))
    text = (raw or "")
    ok = p.returncode != 0 and not has_image and any(code in text for code in code_set)
    check(label, ok, f"exit={p.returncode} image_part={has_image} out={text.strip()[:150]!r}")

expect_error("truncated.png", {"IMAGE_TRUNCATED"}, "negative original 33-byte truncated PNG")

(ws / "empty.png").write_bytes(b"")
expect_error("empty.png", {"IMAGE_EMPTY"}, "negative empty image file")

(ws / "signature-only.png").write_bytes(png[:8])
expect_error("signature-only.png", {"IMAGE_TRUNCATED"}, "negative PNG signature only")

# PNG without IDAT pixel data (valid IHDR/IEND chunks).
no_idat = bytearray(png[:8])
pos = 8
while pos + 12 <= len(png):
    chunk_len = int.from_bytes(png[pos:pos + 4], "big")
    end = pos + 12 + chunk_len
    ctype = png[pos + 4:pos + 8]
    if ctype != b"IDAT":
        no_idat.extend(png[pos:end])
    pos = end
(ws / "no-pixel-data.png").write_bytes(bytes(no_idat))
expect_error("no-pixel-data.png", {"IMAGE_TRUNCATED"}, "negative PNG without pixel data")

corrupt = bytearray(png)
idat = png.find(b"IDAT")
corrupt[idat + 8] ^= 0xFF
(ws / "corrupted-data.png").write_bytes(bytes(corrupt))
expect_error("corrupted-data.png", {"IMAGE_CORRUPTED", "IMAGE_TRUNCATED"}, "negative PNG corrupted image data")

bad_crc = bytearray(png)
bad_crc[30] ^= 0xFF  # IHDR chunk CRC
(ws / "bad-crc.png").write_bytes(bytes(bad_crc))
expect_error("bad-crc.png", {"IMAGE_CORRUPTED"}, "negative PNG invalid required chunk integrity")

for name, fmt in [
    ("incomplete.jpg", "JPEG"),
    ("incomplete.gif", "GIF"),
    ("incomplete.webp", "WEBP"),
]:
    tmp = ws / ("full-" + name)
    Image.new("RGB", (32, 32), (40, 80, 160)).save(tmp, format=fmt)
    raw = tmp.read_bytes()
    (ws / name).write_bytes(raw[:max(4, len(raw) * 2 // 3)])
    expect_error(name, {"IMAGE_TRUNCATED", "IMAGE_CORRUPTED"}, f"negative incomplete {fmt}")

(ws / "not-an-image.png").write_text("definitely not an image")
expect_error("not-an-image.png", {"IMAGE_UNSUPPORTED_FORMAT"}, "negative non-image with .png extension")

Image.new("RGB", (4, 4), (1, 2, 3)).save(ws / "unsupported.bmp", format="BMP")
expect_error("unsupported.bmp", {"IMAGE_UNSUPPORTED_FORMAT"}, "negative unsupported BMP format")

huge_dims = bytearray(png)
huge_dims[16:24] = (20000).to_bytes(4, "big") * 2
(ws / "huge-dims.png").write_bytes(bytes(huge_dims))
expect_error("huge-dims.png", {"IMAGE_DIMENSIONS_EXCEEDED"}, "negative excessive dimensions")

huge_mem = bytearray(png)
huge_mem[16:24] = (10000).to_bytes(4, "big") * 2
(ws / "huge-memory.png").write_bytes(bytes(huge_mem))
expect_error("huge-memory.png", {"IMAGE_MEMORY_LIMIT"}, "negative excessive decoded memory")

many_frames = [Image.new("RGB", (2, 2), (i % 250, 20, 30)) for i in range(80)]
many_frames[0].save(ws / "too-many-frames.gif", save_all=True,
                    append_images=many_frames[1:], duration=30, loop=0)
expect_error("too-many-frames.gif", {"IMAGE_MEMORY_LIMIT"}, "negative excessive animated GIF frame count")

# Distinct noise frames keep Pillow's WebP muxer from collapsing frames.
webp_frames = []
for i in range(80):
    frame = Image.new("RGB", (8, 8))
    px = frame.load()
    for y in range(8):
        for x in range(8):
            px[x, y] = ((x * 17 + y * 31 + i * 7) % 256,
                        (x * 13 + y * 19 + i * 11) % 256,
                        (x * 5 + y * 23 + i * 13) % 256)
    webp_frames.append(frame)
webp_frames[0].save(ws / "too-many-frames.webp", format="WEBP", save_all=True,
                    append_images=webp_frames[1:], duration=30, loop=0)
expect_error("too-many-frames.webp", {"IMAGE_MEMORY_LIMIT"}, "negative excessive animated WebP frame count")

expect_error("missing-image.png", {"No such file", "cannot", "IMAGE"}, "negative missing image file")

if os.geteuid() != 0:
    denied = ws / "denied.png"
    denied.write_bytes(png)
    os.chmod(denied, 0)
    try:
        p, value, raw = env.call_image("denied.png")
        has_image = bool(value and isinstance(value.get("content"), list)
                         and any(part.get("type") == "image" for part in value["content"]))
        check("negative permission-denied image file",
              p.returncode != 0 and not has_image and "permission" in (raw or "").lower(),
              f"exit={p.returncode} out={(raw or '').strip()[:140]!r}")
    finally:
        os.chmod(denied, 0o644)
else:
    print("SKIP permission-denied test because tests are running as root")

# Recovery: after every rejection, a valid request still succeeds.
p, value, raw = env.call_image("valid.png")
ok = (p.returncode == 0 and value and any(part.get("type") == "image" for part in value["content"]))
check("positive subsequent valid request succeeds after rejections", bool(ok),
      f"exit={p.returncode} out={raw[:100]!r}")

print("\n=== Repeated image processing resource check (single long-lived process) ===")
proc = subprocess.Popen(
    [BIN, "--config", str(env.cfg), "serve-stdio"],
    cwd=ws, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    text=True, bufsize=1,
)

def rpc(req):
    proc.stdin.write(json.dumps(req) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    return json.loads(line)

init = rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "img-test", "version": "1"}}})
assert init["result"]["serverInfo"]["name"] == "mcp-ide"
proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
proc.stdin.flush()

def rss_kb(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    return 0

def fd_count(pid):
    return len(list(Path(f"/proc/{pid}/fd").iterdir()))

samples = []
errors = 0
for i in range(30):
    path = "valid.png" if i % 3 != 2 else "truncated.png"
    resp = rpc({"jsonrpc": "2.0", "id": 100 + i, "method": "tools/call",
                "params": {"name": "read_image", "arguments": {"file_path": path}}})
    result = resp.get("result") or {}
    has_image = any(part.get("type") == "image" for part in result.get("content", []))
    if path == "valid.png":
        if result.get("isError") or not has_image:
            errors += 1
    else:
        if not result.get("isError") or has_image:
            errors += 1
    if i in (4, 14, 29):
        samples.append((rss_kb(proc.pid), fd_count(proc.pid)))
proc.stdin.close()
proc.wait(10)
check("IMG-E2E-05 repeated valid/invalid calls keep memory and descriptors bounded",
      proc.returncode == 0 and errors == 0 and samples[-1][0] - samples[0][0] < 40 * 1024
      and samples[-1][1] <= samples[0][1] + 2,
      f"exits={proc.returncode} errors={errors} rss_fd_samples={samples}")

print(f"\n{len(failed)} failed checks", failed)
sys.exit(bool(failed))
