# assets

- `atlas_1x.r8`, `atlas_2x.r8`: the 95 printable ASCII glyphs (16x6 grid, 8-bit
  coverage, 10x18 and 20x36 px cells) rendered from **JetBrains Mono**,
  Copyright 2020 JetBrains s.r.o., Apache License 2.0 (`FONT-LICENSE-Apache-2.0`).
- `ramp.txt`: ring glyphs ordered by ink, darkest first.

Regenerate with `python3 tools/gen_atlas.py` (needs python3-cairo and the font).
