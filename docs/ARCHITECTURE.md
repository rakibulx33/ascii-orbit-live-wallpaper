# Architecture

One Rust binary with two threads: a sampler thread reads `/proc` once per second and sends snapshots over a bounded channel, and the main thread runs one `poll()` loop for everything else. A slow `/proc` scan or a dead network mount can never freeze a frame. A small GNOME Shell extension supplies the session state.

```
main.rs   poll(X11 fd, D-Bus fds, mouse fds, timer)
 ├─ feed.rs     1 Hz   /proc -> Snapshot (pure parsers + hostility classifier), sampler thread
 ├─ panels.rs   twice a second  corner slots on every monitor, scored by what they would cover (pure, tested)
 ├─ cam.rs      per frame  the solar system (world positions from time), pinhole camera,
 │                         springs, director shots, manual steering, picking
 ├─ broker.rs   async  extension: Pointer / State / OverDesktop, UPower OnBattery
 ├─ input.rs    opt.   evdev mice: motion wake + click pulse
 ├─ sim.rs      30 Hz  the war: ships, defenders, rockets, phases, commander AI
 │   └─ brain.rs        offender history + tactic weights (~/.local/state/ascii-orbit/brain.json)
 ├─ draw.rs     per tick  RGBA8 overlay: sprites, HUD, tooltip, caption
 ├─ gfx.rs      per frame GL 3.3: SCENE -> cell field, COMPOSE -> screen
 └─ platform.rs X11 desktop window + EGL
```

## Data flow

1. `feed::Sampler::sample()` runs once per second (~3 ms for 400 processes). It reads `/proc/stat`, `meminfo`, `vmstat` (swap I/O and OOM kills), `pressure/*` (PSI), `net/dev`, `mounts` with `statvfs`, `diskstats`, and `/proc/<pid>/stat`.
   - `/proc/<pid>/io` is read only for the user's own processes that are using CPU.
   - Every 5 s it also reads `/proc/net/tcp{,6}`. Socket inodes map to pids through `/proc/<pid>/fd`, only for the user's own processes and only for suspicious inodes. Inodes that cannot be mapped are cached so they are not rescanned.
   - `classify()` is a pure function from vitals to `(Kind, power)`. Power is the process's share of the machine, between 0 and 1. A hostile stays tagged for 5 s after it calms down, so ships do not flicker.
2. `Battle::feed(snapshot)`:
   - Computes **pressure** from CPU, memory above 70%, swap I/O, PSI (I/O counts only above its 5-minute baseline) and load.
   - Updates the planet uniforms: core heat, ring bands, atmosphere.
   - Reconciles ships by `(pid, starttime)`, so a reused pid is a different ship.
   - When a ship disappears from the hostile list, that is a kill. It is credited to the defender type that hunts that kind of ship.
3. The sim works in screen space around the projected planet: each frame `Scene::view()` projects the worlds through the camera into a `View` (planet centre, radius, ring basis, and where the star, gate and moons are on screen). Ships live around their home world (hogs the star, intruders the gate, the rest the planet) and arrive through the gate.
   `Battle::tick()` runs at a fixed 30 Hz. It handles phases, the commander utility AI (re-planned every second, weights learned from war outcomes), motion, fire, shots, rockets and sparks. It is **deterministic**: it never reads the wall clock or the OS. The same snapshots fed at the same ticks with the same seed produce the same state; a test enforces this.
4. `Battle::stamp()` writes one texel per character cell into the overlay:

   | Channel | Meaning |
   |---|---|
   | R | glyph (ASCII − 32) |
   | G | palette slot |
   | B | brightness |
   | A | flag bit 0: blank the scene under the cell, used for the HUD and tooltips |

   The overlay is uploaded only on frames where the sim ticked.
5. `Gfx::render()` draws in two passes.
   - **Pass 1** casts one ray per character cell from the camera and evaluates the scene into an RGBA16F texture (`rgb` + glyph id), then generates mipmaps. The worlds are analytic: ray–sphere for the star, planet and moons, ray–plane for the rings, the gate and the ecliptic (belt, orbit lines). The sky is a function of the ray direction only, so stars turn with the camera; each star and asteroid is drawn only by the cell its centre projects into, so it stays one glyph.
   - A small **bloom pass** blurs the cell field once per cell (two mip levels) into a cell-sized texture.
   - **Pass 2** draws each glyph 1:1 from the embedded font atlas, adds the bloom with one bilinear fetch, tonemaps and dithers. This per-pixel pass is most of the GPU time, so it does as little as possible.

## Panels and monitors

`geometry()` turns the monitor layout into a `Geo`: the camera centres on the primary monitor's work area (minus the 8% icon column) and fits its focal length to `min(height, width * 9/16)`, so a portrait or narrow monitor still frames every world. The map, console and war report are not fixed: `Scene::place()` hands `panels::Placer` the worlds (with their name tags), ships and the title card as weighted obstacles; the placer scores the four corners of every monitor's work area, keeps panels apart, and moves one only if a corner is clearly better, has stayed better for 1.5 s and the panel has stood still for 7 s (or it is badly covered). A move fades out, jumps, fades in. `Layout::parse` builds any monitor setup for tests and `--snap --layout`; `tests::every_layout_frames_every_world_and_keeps_panels_apart` runs nine of them.

## Window layering (GNOME, important)

- The window is an X11 (Xwayland) window with `_NET_WM_WINDOW_TYPE_DESKTOP`, no decorations, sticky, and with an **empty input shape** so every click falls through to the desktop.
- It is mapped with `StackMode::BELOW`.
- **Never set `_NET_WM_STATE_BELOW`.** Mutter then promotes a DESKTOP window above DING's desktop-icon windows and hides the icons.
- The extension listens for `restacked` and lowers our window (WM_CLASS `ascii-orbit`, title `ascii-orbit-wallpaper`) whenever it sits above a DING window. It does this at an idle priority lower than DING's own restack.
- Xlib opens the display (it is dlopen'd) and x11rb uses its XCB connection. NVIDIA's EGL only accepts an Xlib `Display*`.
- EGL prefers the Mesa vendor through `__EGL_VENDOR_LIBRARY_FILENAMES`. If that fails, the process re-execs once with any vendor, for NVIDIA-only machines.

## Governor

| State | fps |
|---|---|
| Locked, idle (5 min), overview, or every monitor fullscreen | 0. The loop sleeps on the bus fd. |
| Pointer moved in the last 4 s | `fps` (30) |
| Boot, victory or defeat animation | ≤ 30 |
| War | ≤ 24 |
| Calm | `idle_fps` (15) |
| Any monitor fullscreen | ≤ `idle_fps` |
| On battery | ≤ `battery_fps` (12) |

With evdev mice available, the pointer is only asked of GNOME Shell while the mouse moves (plus a 1 s backstop), so an idle pointer costs the shell nothing.

Frames are paced on a fixed cadence (the period is added, never restarted from the wake time) and the poll timeout rounds up, so the loop neither drifts nor spins. After a stall the sim runs at most 0.1 s of ticks, so it slows down rather than jumps.

`stats.json` (`~/.cache/ascii-orbit/`) records its own costs every 10 s: `ms_sample_per_s`, `ms_sim_per_frame`, `ms_gl_per_frame` (CPU side), `ms_gpu_per_frame` (GPU timer queries, read a frame late so nothing waits), and hitch telemetry: `hitches` (frames later than 2 periods), `max_gap_ms` and `max_swap_ms` (time spent in the buffer swap, i.e. waiting on the compositor).

D-Bus calls to the extension that get no reply within 1.5 s are dropped and retried, and while paused the wallpaper re-asks the shell state every 10 s, so a lost reply or signal can never freeze the pointer or leave it paused.

## Shell extension (`shell-extension/`, D-Bus `local.AsciiOrbit`)

| Member | Returns / does |
|---|---|
| `Pointer() -> (x, y, mods)` | Pointer position and modifiers |
| `State() -> a{sv}` | `fullscreen: ab`, `locked`, `overview`, `idle` |
| `StateChanged` signal | Pushed on every change, so the wallpaper never has to poll for it |
| `OverDesktop(x, y) -> b` | Whether that point is bare desktop and not an app, panel or dock |
| `Stack() -> as` | Debugging: window actors from bottom to top |

GNOME Shell loads changes to the extension only at the next login.

## Invariants worth a test

- Visual only: nothing in the codebase sends signals to other processes. `kill()` exists only for `ascii-orbit off/reload`, and it targets our own pid from the lock file.
- `cmdline` is never read.
- Caps: 48 hostiles (12 zombies), 160 shots, 240 sparks, 6 rockets.
- `Brain` saves are atomic (tmp file + rename). Older formats are kept as `brain.v2.json`.
