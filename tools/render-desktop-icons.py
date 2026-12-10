"""Rebuild the desktop icon exports from app-icon.svg (requires resvg CLI 0.45.1)."""

from pathlib import Path
import struct
import subprocess
import xml.etree.ElementTree as ET

ASSETS = Path(__file__).resolve().parents[1] / "crates/desktop/assets"
ICON_SIZES = (16, 24, 32, 48, 64, 128, 256)

# Fit the continuous macOS corner curve in the source's 512-unit viewBox,
# accounting for the backplate's centered 9-unit bezel stroke.
MACOS_BACKPLATE_PATH = (
    "M197.5 4.5 H314.5 "
    "C390.3 4.5 432.3 4.5 469.9 42.1 C507.5 79.7 507.5 121.7 507.5 197.5 V314.5 "
    "C507.5 390.3 507.5 432.3 469.9 469.9 C432.3 507.5 390.3 507.5 314.5 507.5 H197.5 "
    "C121.7 507.5 79.7 507.5 42.1 469.9 C4.5 432.3 4.5 390.3 4.5 314.5 V197.5 "
    "C4.5 121.7 4.5 79.7 42.1 42.1 C79.7 4.5 121.7 4.5 197.5 4.5Z"
)


def dock_svg(source):
    # AppKit scales the whole canvas. The native 824/1024 footprint is 412 px here.
    ns = "http://www.w3.org/2000/svg"
    ET.register_namespace("", ns)
    canvas = ET.Element(f"{{{ns}}}svg", width="512", height="512", viewBox="0 0 512 512")
    canvas.append(ET.Comment(" Generated from app-icon.svg by tools/render-desktop-icons.py. "))
    artwork = ET.fromstring(source)
    backplate = artwork.find(f"{{{ns}}}path[@id='terminal-backplate']")
    if backplate is None:
        raise ValueError("app-icon.svg is missing the terminal-backplate path")
    backplate.set("d", MACOS_BACKPLATE_PATH)
    artwork.attrib.update(x="50", y="50", width="412", height="412")
    canvas.append(artwork)
    ET.indent(canvas, space="  ")
    return ET.tostring(canvas, encoding="utf-8") + b"\n"


def png(source, width):
    return subprocess.check_output(
        ["resvg", "--skip-system-fonts", "--resources-dir", str(ASSETS), "--width", str(width), "-", "-c"],
        input=source,
    )


def windows_ico(source):
    directory = bytearray(struct.pack("<HHH", 0, 1, len(ICON_SIZES)))
    payload = bytearray()
    data_start = 6 + 16 * len(ICON_SIZES)
    for size in ICON_SIZES:
        frame = png(source, size)
        # ICO encodes a 256 px dimension as zero; each frame is a 32-bit RGBA PNG.
        entry = struct.pack(
            "<4B2H2I", size % 256, size % 256, 0, 0, 1, 32, len(frame), data_start + len(payload)
        )
        directory.extend(entry)
        payload.extend(frame)
    return directory + payload


def main():
    source = (ASSETS / "app-icon.svg").read_bytes()
    dock = dock_svg(source)
    for name, data in (
        ("app-icon.png", png(source, 512)),
        ("app-icon-macos.svg", dock),
        ("app-icon-macos.png", png(dock, 512)),
        ("app-icon.ico", windows_ico(source)),
    ):
        (ASSETS / name).write_bytes(data)


if __name__ == "__main__":
    main()
