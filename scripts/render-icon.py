#!/usr/bin/env python3
"""Render `assets/icon.svg` into the derived icon files.

Outputs (all next to the SVG):
  assets/icon.png       256x256 PNG (used in README / release archives)
  assets/icon-64.png    64x64 PNG (preview)
  assets/icon-64.rgba   64x64 raw RGBA pixels embedded in `asweep-desktop` at runtime
  assets/icon.ico       multi-size Windows icon embedded into the executables by `build.rs`

`assets/icon.svg` is the single source of truth; this script only rasterises it.

Requirements: Python 3 with Pillow, and Google Chrome or Chromium (headless screenshot of the
SVG). Usage:  python scripts/render-icon.py
"""

from __future__ import annotations

import pathlib
import shutil
import subprocess
import sys
import tempfile

try:
    from PIL import Image
except ImportError:  # pragma: no cover - developer tooling only
    sys.exit("Pillow is required: pip install pillow")

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
SVG = ASSETS / "icon.svg"
CHROME_CANDIDATES = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
]


def find_chrome() -> str:
    for candidate in CHROME_CANDIDATES:
        path = shutil.which(candidate) or (candidate if pathlib.Path(candidate).is_file() else None)
        if path:
            return path
    sys.exit("Chrome/Chromium not found; install it or render assets/icon.svg manually")


def render_256(chrome: str, workdir: pathlib.Path) -> pathlib.Path:
    out = workdir / "icon-256.png"
    url = SVG.resolve().as_uri()
    subprocess.run(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--force-device-scale-factor=1",
            "--window-size=256,256",
            "--default-background-color=00000000",
            f"--screenshot={out}",
            url,
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return out


def main() -> None:
    if not SVG.is_file():
        sys.exit(f"missing {SVG}")
    chrome = find_chrome()
    with tempfile.TemporaryDirectory() as tmp:
        raw = render_256(chrome, pathlib.Path(tmp))
        im = Image.open(raw).convert("RGBA")
        if im.size != (256, 256):
            sys.exit(f"expected a 256x256 render, got {im.size}")

    im.save(ASSETS / "icon.png")
    small = im.resize((64, 64), Image.LANCZOS)
    small.save(ASSETS / "icon-64.png")
    (ASSETS / "icon-64.rgba").write_bytes(small.tobytes())
    im.save(ASSETS / "icon.ico", format="ICO", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    for name in ("icon.png", "icon-64.png", "icon-64.rgba", "icon.ico"):
        print(f"{name}: {(ASSETS / name).stat().st_size} bytes")


if __name__ == "__main__":
    main()
