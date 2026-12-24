#!/usr/bin/env python3
"""Bake the legacy NymLite SVG flags into one rounded-rect PNG atlas.

Development-time only (not part of the Rust build). The legacy assets are
square SVGs carrying their own circular mask; the mask is stripped here and
the tiles get a small rounded-rectangle alpha instead, so the wide 24x17
flag boxes show rectangular flags. The atlas stores 64x64 RGBA tiles so the
UI can crop them the same way (`object-fit: cover`).

Usage (from nymlite-desktop/):
    python tools/gen-flags.py

Requires Pillow (`pip install pillow`). Source flags come from
`tools/flags/*.svg` (vendored from the retired legacy Tauri app).
"""

import math
import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw

TILE = 64
SUPERSAMPLE = 3
SIZE = TILE * SUPERSAMPLE
COLUMNS = 16

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "tools" / "flags"
OUT_DIR = ROOT / "crates" / "nymlite-app" / "src" / "assets"


def parse_color(value):
    if not value:
        return None
    value = value.strip().lower()
    if value in ("none", "transparent"):
        return None
    named = {"white": "#ffffff", "black": "#000000"}
    value = named.get(value, value)
    if value.startswith("#"):
        h = value[1:]
        if len(h) == 3:
            h = "".join(c * 2 for c in h)
        if len(h) == 6:
            return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16), 255)
    return (0, 0, 0, 255)


def tokenize_path(d):
    tokens = re.findall(
        r"[MmLlHhVvCcSsQqTtAaZz]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?", d
    )
    i = 0
    while i < len(tokens):
        yield tokens[i]
        i += 1


def is_command(tok):
    return len(tok) == 1 and tok in "MmLlHhVvCcSsQqTtAaZz"


def arc_to_points(x1, y1, rx, ry, phi_deg, large_arc, sweep, x2, y2):
    """Endpoint-to-center elliptical arc conversion (SVG spec F.6.5)."""
    if rx == 0 or ry == 0 or (x1 == x2 and y1 == y2):
        return [(x2, y2)]
    rx, ry = abs(rx), abs(ry)
    phi = math.radians(phi_deg % 360.0)
    cos_phi, sin_phi = math.cos(phi), math.sin(phi)
    dx2 = (x1 - x2) / 2.0
    dy2 = (y1 - y2) / 2.0
    x1p = cos_phi * dx2 + sin_phi * dy2
    y1p = -sin_phi * dx2 + cos_phi * dy2
    lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry)
    if lam > 1:
        scale = math.sqrt(lam)
        rx *= scale
        ry *= scale
    num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    factor = math.sqrt(max(0.0, num / den)) if den else 0.0
    if large_arc == sweep:
        factor = -factor
    cxp = factor * rx * y1p / ry
    cyp = -factor * ry * x1p / rx
    cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) / 2.0
    cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) / 2.0

    def angle(ux, uy, vx, vy):
        dot = ux * vx + uy * vy
        det = ux * vy - uy * vx
        return math.atan2(det, dot)

    theta1 = angle(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    delta = angle(
        (x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry
    )
    if not sweep and delta > 0:
        delta -= 2 * math.pi
    elif sweep and delta < 0:
        delta += 2 * math.pi
    steps = max(4, min(96, int(abs(delta) * max(rx, ry) / 3.0) + 2))
    points = []
    for k in range(1, steps + 1):
        t = theta1 + delta * k / steps
        ct, st = math.cos(t), math.sin(t)
        x = cos_phi * rx * ct - sin_phi * ry * st + cx
        y = sin_phi * rx * ct + cos_phi * ry * st + cy
        points.append((x, y))
    return points


def flatten_cubic(p0, p1, p2, p3, steps=16):
    out = []
    for k in range(1, steps + 1):
        t = k / steps
        mt = 1 - t
        a, b, c, d = mt * mt * mt, 3 * mt * mt * t, 3 * mt * t * t, t * t * t
        out.append(
            (
                a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0],
                a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1],
            )
        )
    return out


def parse_path(d):
    tokens = list(tokenize_path(d))
    subpaths = []
    current = []
    pos = (0.0, 0.0)
    start = (0.0, 0.0)
    prev_cmd = None
    last_ctrl = None
    i = 0

    def next_float():
        nonlocal i
        value = float(tokens[i])
        i += 1
        return value

    def next_flag():
        nonlocal i
        tok = tokens[i]
        i += 1
        if tok in ("0", "1"):
            return int(tok)
        return 1 if float(tok) != 0.0 else 0

    cmd = None
    while i < len(tokens):
        if is_command(tokens[i]):
            cmd = tokens[i]
            i += 1
        elif cmd is None:
            i += 1
            continue
        rel = cmd.islower()
        c = cmd.upper()
        if c == "Z":
            if current:
                subpaths.append(current)
                current = []
            pos = start
            last_ctrl = None
            prev_cmd = cmd
            cmd = None
            continue
        if c == "M":
            x, y = next_float(), next_float()
            if rel:
                x += pos[0]
                y += pos[1]
            if current:
                subpaths.append(current)
            current = [(x, y)]
            pos = (x, y)
            start = pos
            last_ctrl = None
            cmd = "l" if rel else "L"
        elif c == "L":
            x, y = next_float(), next_float()
            if rel:
                x += pos[0]
                y += pos[1]
            pos = (x, y)
            current.append(pos)
            last_ctrl = None
        elif c == "H":
            x = next_float() + (pos[0] if rel else 0.0)
            pos = (x, pos[1])
            current.append(pos)
            last_ctrl = None
        elif c == "V":
            y = next_float() + (pos[1] if rel else 0.0)
            pos = (pos[0], y)
            current.append(pos)
            last_ctrl = None
        elif c in ("C", "S"):
            if c == "C":
                x1, y1 = next_float(), next_float()
                if rel:
                    x1 += pos[0]
                    y1 += pos[1]
            else:
                if prev_cmd and prev_cmd.upper() in ("C", "S") and last_ctrl:
                    x1 = 2 * pos[0] - last_ctrl[0]
                    y1 = 2 * pos[1] - last_ctrl[1]
                else:
                    x1, y1 = pos
            x2, y2 = next_float(), next_float()
            x, y = next_float(), next_float()
            if rel:
                x2 += pos[0]
                y2 += pos[1]
                x += pos[0]
                y += pos[1]
            current.extend(flatten_cubic(pos, (x1, y1), (x2, y2), (x, y)))
            last_ctrl = (x2, y2)
            pos = (x, y)
        elif c in ("Q", "T"):
            if c == "Q":
                x1, y1 = next_float(), next_float()
                if rel:
                    x1 += pos[0]
                    y1 += pos[1]
            else:
                if prev_cmd and prev_cmd.upper() in ("Q", "T") and last_ctrl:
                    x1 = 2 * pos[0] - last_ctrl[0]
                    y1 = 2 * pos[1] - last_ctrl[1]
                else:
                    x1, y1 = pos
            x, y = next_float(), next_float()
            if rel:
                x += pos[0]
                y += pos[1]
            p0 = pos
            steps = 16
            for k in range(1, steps + 1):
                t = k / steps
                mt = 1 - t
                current.append(
                    (
                        mt * mt * p0[0] + 2 * mt * t * x1 + t * t * x,
                        mt * mt * p0[1] + 2 * mt * t * y1 + t * t * y,
                    )
                )
            last_ctrl = (x1, y1)
            pos = (x, y)
        elif c == "A":
            rx, ry, rot = next_float(), next_float(), next_float()
            large = next_flag()
            sweep = next_flag()
            x, y = next_float(), next_float()
            if rel:
                x += pos[0]
                y += pos[1]
            current.extend(
                arc_to_points(pos[0], pos[1], rx, ry, rot, large, sweep, x, y)
            )
            pos = (x, y)
            last_ctrl = None
        else:
            i += 1
            continue
        prev_cmd = cmd
        # Implicit repeated command: keep cmd (M already became L)
        if c == "Z":
            cmd = None
    if current:
        subpaths.append(current)
    return [p for p in subpaths if len(p) >= 3]


def ellipse_points(cx, cy, rx, ry, steps=64):
    return [
        (
            cx + rx * math.cos(2 * math.pi * k / steps),
            cy + ry * math.sin(2 * math.pi * k / steps),
        )
        for k in range(steps)
    ]


def rect_points(x, y, w, h, rx=0.0, ry=0.0):
    if rx <= 0 and ry <= 0:
        return [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
    rx = rx or ry
    ry = ry or rx
    pts = []
    corners = [
        (x + w - rx, y + ry, -90),
        (x + w - rx, y + h - ry, 0),
        (x + rx, y + h - ry, 90),
        (x + rx, y + ry, 180),
    ]
    for cx, cy, start in corners:
        for k in range(9):
            a = math.radians(start + 90 * k / 8)
            pts.append((cx + rx * math.cos(a), cy + ry * math.sin(a)))
    return pts


def translate_points(points, dx, dy):
    if dx == 0 and dy == 0:
        return points
    return [(x + dx, y + dy) for x, y in points]


ATTR_RE = re.compile(r'([a-zA-Z:-]+)\s*=\s*"([^"]*)"')
TRANSFORM_RE = re.compile(r"translate\(\s*([-+0-9.eE]+)(?:[\s,]+([-+0-9.eE]+))?\s*\)")


def parse_translate(transform):
    if not transform:
        return (0.0, 0.0)
    m = TRANSFORM_RE.search(transform)
    if not m:
        return (0.0, 0.0)
    dx = float(m.group(1))
    dy = float(m.group(2)) if m.group(2) else 0.0
    return (dx, dy)


def render_flag(svg_text):
    vb = re.search(r'viewBox="([^"]+)"', svg_text)
    if vb:
        vals = [float(v) for v in re.split(r"[\s,]+", vb.group(1).strip())]
        vx, vy, vw, vh = vals
    else:
        width = re.search(r'width="([0-9.]+)"', svg_text)
        height = re.search(r'height="([0-9.]+)"', svg_text)
        vx = vy = 0.0
        vw = float(width.group(1)) if width else 512.0
        vh = float(height.group(1)) if height else 512.0

    img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    # Strip the <defs>...</defs> block (masks/clipPaths) before collecting shapes.
    body = re.sub(r"<defs>.*?</defs>", "", svg_text, flags=re.S)

    stack = [(None, (0.0, 0.0))]
    for m in re.finditer(r"<(/?)([a-zA-Z]+)([^>]*)>", body):
        closing, tag, attr_text = m.group(1), m.group(2), m.group(3)
        tag_l = tag.lower()
        if tag_l in ("script", "mask", "defs", "clipPath", "svg", "title"):
            continue
        if closing:
            if tag_l == "g" and len(stack) > 1:
                stack.pop()
            continue
        attrs = dict(ATTR_RE.findall(attr_text))
        parent_fill, parent_tf = stack[-1]
        fill = attrs.get("fill", parent_fill)
        tx, ty = parse_translate(attrs.get("transform"))
        tf = (parent_tf[0] + tx, parent_tf[1] + ty)
        if tag_l == "g":
            stack.append((fill, tf))
            continue
        color = parse_color(fill)
        if color is None:
            continue

        scale = SIZE / vw
        if abs(vw - vh) > 1e-6:
            # Fit the larger axis; we only have square tiles.
            scale = SIZE / max(vw, vh)
        ox = -vx * scale
        oy = -vy * scale

        def to_px(points, tf=tf):
            dx = tf[0]
            dy = tf[1]
            return [((x + dx) * scale + ox, (y + dy) * scale + oy) for x, y in points]

        if tag_l == "path":
            d = attrs.get("d", "")
            for sub in parse_path(d):
                pts = to_px(sub)
                if len(pts) >= 3:
                    draw.polygon(pts, fill=color)
        elif tag_l == "circle":
            cx = float(attrs.get("cx", 0))
            cy = float(attrs.get("cy", 0))
            r = float(attrs.get("r", 0))
            if r > 0:
                pts = to_px(ellipse_points(cx, cy, r, r))
                draw.polygon(pts, fill=color)
        elif tag_l == "ellipse":
            cx = float(attrs.get("cx", 0))
            cy = float(attrs.get("cy", 0))
            rx = float(attrs.get("rx", 0))
            ry = float(attrs.get("ry", 0))
            if rx > 0 and ry > 0:
                pts = to_px(ellipse_points(cx, cy, rx, ry))
                draw.polygon(pts, fill=color)
        elif tag_l == "rect":
            x = float(attrs.get("x", 0))
            y = float(attrs.get("y", 0))
            w = float(attrs.get("width", 0))
            h = float(attrs.get("height", 0))
            rx = float(attrs.get("rx", 0) or 0)
            ry = float(attrs.get("ry", 0) or 0)
            if w > 0 and h > 0:
                pts = to_px(rect_points(x, y, w, h, rx, ry))
                draw.polygon(pts, fill=color)

    # Rounded-rectangle mask (r=8 at tile scale), matching the shipped atlas.
    mask = Image.new("L", (SIZE, SIZE), 0)
    md = ImageDraw.Draw(mask)
    md.rounded_rectangle((0, 0, SIZE - 1, SIZE - 1), radius=8 * SUPERSAMPLE, fill=255)
    img.putalpha(mask)

    return img.resize((TILE, TILE), Image.LANCZOS)


def main():
    files = sorted(SRC.glob("*.svg"))
    if not files:
        print(f"no flags found in {SRC}", file=sys.stderr)
        return 1
    codes = [p.stem.lower() for p in files]
    rows = (len(files) + COLUMNS - 1) // COLUMNS
    atlas = Image.new("RGBA", (COLUMNS * TILE, rows * TILE), (0, 0, 0, 0))

    for idx, path in enumerate(files):
        svg = path.read_text(encoding="utf-8")
        tile = render_flag(svg)
        col, row = idx % COLUMNS, idx // COLUMNS
        atlas.paste(tile, (col * TILE, row * TILE))
        if (idx + 1) % 32 == 0:
            print(f"  {idx + 1}/{len(files)} {path.stem}")

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    png_path = OUT_DIR / "flags_atlas.png"
    atlas.save(png_path, optimize=True)

    rs_path = OUT_DIR / "flags_gen.rs"
    lines = [
        "// Generated by `tools/gen-flags.py` from `tools/flags/*.svg`.",
        "// Do not edit by hand. Tiles are 64x64 RGBA, columns-major row-major.",
        "",
        "pub const FLAG_TILE: u32 = %d;" % TILE,
        "pub const FLAG_COLUMNS: u32 = %d;" % COLUMNS,
        "pub const FLAG_ROWS: u32 = %d;" % rows,
        'pub const FLAG_ATLAS_PNG: &[u8] = include_bytes!("flags_atlas.png");',
        "",
        "/// Lowercase ISO 3166-1 alpha-2 codes (plus legacy aliases), sorted.",
        "#[rustfmt::skip]",
        "pub const FLAG_CODES: [&str; %d] = [" % len(codes),
    ]
    for i in range(0, len(codes), 12):
        chunk = ", ".join(f'"{c}"' for c in codes[i : i + 12])
        lines.append(f"    {chunk},")
    lines.append("];")
    lines.append("")
    rs_path.write_text("\n".join(lines), encoding="utf-8")

    print(
        f"wrote {png_path} ({png_path.stat().st_size} bytes), {len(codes)} flags, {COLUMNS}x{rows} tiles"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
