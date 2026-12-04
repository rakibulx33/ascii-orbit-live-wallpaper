#!/usr/bin/env python3
"""One-off: render the ASCII glyph atlas (32..126, 16x6 grid) to raw R8 files.

The Rust binary embeds these with include_bytes!, so no font library is needed
at runtime. Font: JetBrains Mono (Apache-2.0, see assets/README.md). Needs python3-cairo.
  python3 tools/gen_atlas.py
"""
import os
import sys

import cairo

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "assets")
CELL_W, CELL_H = 10, 18
FONT = os.environ.get("ORBIT_FONT", "JetBrains Mono")
RING_CHARS = ".:-=+*xo%#$10[](){}/\\<>I75ESX&B8M@"


def build(cw, ch):
    surf = cairo.ImageSurface(cairo.FORMAT_A8, 16 * cw, 6 * ch)
    ctx = cairo.Context(surf)
    fo = cairo.FontOptions()
    fo.set_antialias(cairo.ANTIALIAS_GRAY)
    fo.set_hint_style(cairo.HINT_STYLE_SLIGHT)
    fo.set_hint_metrics(cairo.HINT_METRICS_OFF)
    ctx.set_font_options(fo)
    ctx.select_font_face(FONT, cairo.FONT_SLANT_NORMAL, cairo.FONT_WEIGHT_NORMAL)
    ctx.set_font_size(20)
    size = min(20 * cw * 0.98 / ctx.text_extents("M").x_advance, ch * 0.92)
    ctx.set_font_size(size)
    asc, desc = ctx.font_extents()[0], ctx.font_extents()[1]
    base = (ch - (asc + desc)) / 2 + asc
    ctx.set_source_rgba(1, 1, 1, 1)
    for g in range(95):
        ex = ctx.text_extents(chr(32 + g))
        ctx.save()
        ctx.rectangle((g % 16) * cw, (g // 16) * ch, cw, ch)
        ctx.clip()
        ctx.move_to((g % 16) * cw + (cw - ex.x_advance) / 2, (g // 16) * ch + base)
        ctx.show_text(chr(32 + g))
        ctx.restore()
    surf.flush()
    data, stride, w = bytes(surf.get_data()), surf.get_stride(), 16 * cw
    tight = b"".join(data[y * stride:y * stride + w] for y in range(6 * ch))

    def ink(g):
        x0, y0 = (g % 16) * cw, (g // 16) * ch
        return sum(sum(tight[(y0 + y) * w + x0:(y0 + y) * w + x0 + cw]) for y in range(ch))
    ramp = sorted({ord(c) - 32 for c in RING_CHARS}, key=ink)[:32]
    return tight, ramp


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    for sc in (1, 2):
        data, ramp = build(CELL_W * sc, CELL_H * sc)
        with open(os.path.join(OUT, f"atlas_{sc}x.r8"), "wb") as f:
            f.write(data)
        if sc == 1:
            with open(os.path.join(OUT, "ramp.txt"), "w") as f:
                f.write(",".join(map(str, ramp)) + "\n")
    print("atlas written to", os.path.normpath(OUT), file=sys.stderr)
