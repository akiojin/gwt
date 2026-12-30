#!/usr/bin/env python3
"""Draw every icon of gwt from the three SVG files in assets/icons/source.

    python3 scripts/build-icons.py                    # draw again
    python3 scripts/build-icons.py --check <folder>   # draw elsewhere and compare

- icon.svg: the icon from 48 px up. `tile` is its rounded ground and `edge` the
  light on its rim; both are left out where the system cuts the shape itself.
- icon-small.svg: the same icon with fewer, thicker shapes, up to 32 px.
- menubar.svg: black on nothing, for the macOS menu bar.

It needs Python and the librsvg and cairo libraries (Linux), nothing else. The
result is committed, with the digests of what it was made from in built.json,
so that a build of gwt never needs them; scripts/test_release_assets.cjs fails
when a source changed and the icons did not.
"""
import ctypes
import hashlib
import json
import re
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "assets/icons/source"


class Box(ctypes.Structure):
    _fields_ = [(name, ctypes.c_double) for name in ("x", "y", "width", "height")]


def libraries():
    rsvg = ctypes.CDLL("librsvg-2.so.2")
    cairo = ctypes.CDLL("libcairo.so.2")
    gobject = ctypes.CDLL("libgobject-2.0.so.0")
    pointer = ctypes.c_void_p
    rsvg.rsvg_handle_new_from_data.restype = pointer
    rsvg.rsvg_handle_new_from_data.argtypes = [ctypes.c_char_p, ctypes.c_size_t, pointer]
    rsvg.rsvg_handle_render_document.argtypes = [pointer, pointer, ctypes.POINTER(Box), pointer]
    cairo.cairo_image_surface_create.restype = pointer
    cairo.cairo_create.restype = pointer
    cairo.cairo_create.argtypes = [pointer]
    cairo.cairo_image_surface_get_data.restype = pointer
    for name in ("cairo_destroy", "cairo_surface_destroy", "cairo_surface_flush", "cairo_image_surface_get_data"):
        getattr(cairo, name).argtypes = [pointer]
    gobject.g_object_unref.argtypes = [pointer]
    return rsvg, cairo, gobject


LIBRARIES = None


def draw(svg, size):
    """RGBA bytes of `svg`, size x size."""
    global LIBRARIES
    LIBRARIES = LIBRARIES or libraries()
    rsvg, cairo, gobject = LIBRARIES
    data = svg.encode()
    handle = rsvg.rsvg_handle_new_from_data(data, len(data), None)
    if not handle:
        raise SystemExit("the SVG cannot be read")
    surface = cairo.cairo_image_surface_create(0, size, size)
    context = cairo.cairo_create(surface)
    if not rsvg.rsvg_handle_render_document(handle, context, ctypes.byref(Box(0, 0, size, size)), None):
        raise SystemExit("the SVG cannot be drawn")
    cairo.cairo_surface_flush(surface)
    raw = ctypes.string_at(cairo.cairo_image_surface_get_data(surface), size * size * 4)
    cairo.cairo_destroy(context)
    cairo.cairo_surface_destroy(surface)
    gobject.g_object_unref(handle)
    pixels = bytearray(len(raw))
    for at in range(0, len(raw), 4):  # cairo: blue first, multiplied by alpha
        blue, green, red, alpha = raw[at : at + 4]
        if alpha:
            pixels[at : at + 4] = bytes(min(255, (value * 255 + alpha // 2) // alpha) for value in (red, green, blue)) + bytes([alpha])
    return bytes(pixels)


def png(svg, size, opaque=False):
    pixels = draw(svg, size)
    if opaque:
        if any(alpha != 255 for alpha in pixels[3::4]):
            raise SystemExit("an icon that must fill its square has a hole")
        channels, kind = 3, 2
        pixels = bytes(value for at, value in enumerate(pixels) if at % 4 != 3)
    else:
        channels, kind = 4, 6
    row = size * channels
    lines = b"".join(b"\0" + pixels[at : at + row] for at in range(0, len(pixels), row))

    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, kind, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(lines, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    head = struct.pack("<HHH", 0, 1, len(images))
    at = len(head) + 16 * len(images)
    entries = b""
    for size, body in images:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(body), at)
        at += len(body)
    return head + entries + b"".join(body for _, body in images)


def packed(values):
    """The run lengths of the classic icon types."""
    out, at, plain = bytearray(), 0, bytearray()

    def flush():
        for start in range(0, len(plain), 128):
            part = plain[start : start + 128]
            out.append(len(part) - 1)
            out.extend(part)
        plain.clear()

    while at < len(values):
        run = 1
        while at + run < len(values) and run < 130 and values[at + run] == values[at]:
            run += 1
        if run >= 3:
            flush()
            out.extend((run + 125, values[at]))
        else:
            plain.extend(values[at : at + run])
        at += run
    flush()
    return bytes(out)


def icns(small, large):
    """16 and 32 px in the classic types, which every macOS reads, the rest as PNG."""
    blocks = []
    for size, color, mask in ((16, b"is32", b"s8mk"), (32, b"il32", b"l8mk")):
        pixels = draw(small, size)
        blocks.append((color, b"".join(packed(pixels[channel::4]) for channel in range(3))))
        blocks.append((mask, pixels[3::4]))
    blocks.append((b"ic11", png(small, 32)))
    for name, size in ((b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)):
        blocks.append((name, png(large, size)))
    body = b"".join(name + struct.pack(">I", len(data) + 8) + data for name, data in blocks)
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def once(pattern, replacement, text):
    text, count = re.subn(pattern, replacement, text)
    if count != 1:
        raise SystemExit(f"the source must hold {pattern} once, and holds it {count} times")
    return text


def viewed(svg, box):
    return once(r'viewBox="0 0 512 512"', f'viewBox="{box}"', svg)


def squared(svg):
    """The whole square is ground: the phone cuts its own shape out of it."""
    svg = once(r'<rect id="tile"[^>]*/>', '<rect width="512" height="512"/>', svg)
    svg = once(r'<rect id="edge"[^>]*/>', "", svg)
    return re.sub(r'<rect x="32" y="32" width="448" height="448" fill', '<rect width="512" height="512" fill', svg)


def with_error(svg):
    """The menu bar icon while an agent has failed: a badge with a mark cut out."""
    head, body = re.fullmatch(r"\s*(<svg[^>]*>)(.*)</svg>\s*", svg, re.S).groups()
    return (
        f'{head}<defs><mask id="under"><rect width="512" height="512" fill="#fff"/><circle cx="392" cy="392" r="124"/></mask>'
        '<mask id="mark"><circle cx="392" cy="392" r="100" fill="#fff"/><path d="M392 338V396" stroke="#000" stroke-width="32"/>'
        f'<path d="M392 420V452" stroke="#000" stroke-width="32"/></mask></defs><g mask="url(#under)">{body}</g>'
        '<rect width="512" height="512" mask="url(#mark)"/></svg>'
    )


def digest(data):
    return hashlib.sha256(data.replace(b"\r\n", b"\n")).hexdigest()


def main():
    target = Path(sys.argv[2]) if sys.argv[1:2] == ["--check"] else ROOT
    icon, small, menubar = ((SOURCE / name).read_text(encoding="utf-8") for name in ("icon.svg", "icon-small.svg", "menubar.svg"))
    # Windows draws icons to the edge of their square, macOS leaves a margin.
    edge = viewed(icon, "32 32 448 448")
    framed = viewed(small, "-37 -37 586 586")
    files = {
        "assets/icons/icon.png": png(icon, 512),
        "assets/icons/icon.ico": ico([(size, png(small if size <= 32 else edge, size)) for size in (32, 16, 24, 48, 64, 256)]),
        "assets/icons/icon.icns": icns(framed, icon),
        "assets/icons/apple-touch-icon.png": png(viewed(squared(icon), "32 32 448 448"), 180, opaque=True),
        "assets/icons/icon-maskable.png": png(squared(icon), 512, opaque=True),
        "assets/tray/tray.png": png(small, 64),
        "assets/tray/menubar-template.png": png(menubar, 36),
        "assets/tray/menubar-template-error.png": png(with_error(menubar), 36),
    }
    sources = [SOURCE / name for name in ("icon.svg", "icon-small.svg", "menubar.svg")] + [Path(__file__).resolve()]
    built = {
        "sources": {path.relative_to(ROOT).as_posix(): digest(path.read_bytes()) for path in sources},
        "files": {name: hashlib.sha256(body).hexdigest() for name, body in files.items()},
    }
    files["assets/icons/source/built.json"] = (json.dumps(built, indent=2) + "\n").encode()
    different = []
    for name, body in files.items():
        path = target / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
        if target != ROOT and (ROOT / name).read_bytes() != body:
            different.append(name)
    print("\n".join(f"{len(body):>8}  {name}" for name, body in files.items()))
    if different:
        raise SystemExit("different from the committed icons: " + ", ".join(different))


if __name__ == "__main__":
    main()
