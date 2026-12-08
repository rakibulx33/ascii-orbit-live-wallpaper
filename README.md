# ascii-orbit

**Your computer as a living solar system at war.** A live ASCII wallpaper for GNOME, filmed by a real 3D camera. Every subsystem is a world: the CPU is the star, RAM is a ringed planet, your disks are its moons, the network is a wormhole gate at the edge of the system. Real processes that hog resources, leak memory, turn into zombies or open suspicious connections fly in through the gate as enemy ships and attack the world they feed on. The more of the machine a process eats, the bigger its ship. The OS's own resource management defends the system.

![war](docs/img/war.png)

Everything on screen comes from your system, read once per second:

| On screen | Is really |
|---|---|
| The star | CPU. It burns brighter with load and turns orange-red under CPU pressure (usage, load, CPU stall). 8 sectors around it are your cores: hot cores throw flares, hogs leave sunspots and fire from the sector of the core they run on. CPU scheduler sentinels `<o>` circle it |
| The ringed planet | RAM. Bright ring / shimmering band / faint ring = used / page cache / free. City lights on the night side are cached pages. It turns ember-red under memory pressure |
| Thin outer ring | Swap. It turns red as it fills |
| Moons | Your disks. Darker = fuller, dust plumes while busy, cracks while a miner eats them |
| The wormhole gate | Network. Its event horizon swirls inward with download, outward with upload. The firewall arc stands here against intruders, and the ring flickers when they hit |
| Asteroid belt | Your processes: denser with more of them. Zombies glow red |
| Comets | A burst of new processes |
| **HOG** gunship `=#>` | A process burning CPU for 3 s or more |
| **LEECH** tanker `(oOOo)` | A process holding more than 3% of RAM, or growing more than 50 MB/min |
| **MINER** driller `[=V=]` | A process doing disk I/O at more than 5 MB/s |
| **ZOMBIE** derelict `~x` | A defunct process that nobody reaped |
| **PHANTOM** `<?>` | A process stuck in uninterruptible I/O (D state) |
| **INTRUDER** raider `}=>` | A new listener on all interfaces, an inbound session from the internet, or an outbound connection on an unusual port |

Ship size is scout, fighter, frigate, cruiser or dreadnought, set by how much of the machine the process uses. Several processes with the same name fly as a fleet behind the hungriest one. Offenders that keep coming back get a `WANTED xN` tag.

**Defenders**:
- `<o>` scheduler sentinels: one per idle share of CPU.
- `o` reclaim drones: free and cached RAM.
- `{+}` the reaper: launches probe rockets at zombies and phantoms.
- `[==]` swap barge.
- `|=|` I/O elevators: they guard busy disks.
- A firewall arc that faces intruders.

**The war is real.** It starts when the system is under sustained pressure. Pressure combines CPU, memory, PSI stall times and load. A big ship or an intruder also starts a war. Defender fire only knocks down a ship's shield, so a ship dies only when its process really exits or calms down.
- **Victory**: the pressure stays low for 20 s.
- **Defeat**: memory is exhausted while swap thrashes, the CPU stays overloaded for 60 s, or the kernel's OOM killer fires.

Every war ends with a report like this:

```
WAR #12 4m12s VICTORY
9 neutralized  mvp scheduler
freed 3.1G ram 140% cpu
if kill firefox[4821] +1.8G ram
```

![victory](docs/img/victory.png)

## The camera

A **director** films the system on its own. It cuts between shots that follow what the machine is doing: a slow orbit of the memory world, a pass through the ring plane, the view from above, the star close up, the gate, a moon flyby, and the whole system. A war cuts to the battle, and the end of a war pulls back to the whole system. Each shot is named in a small title card as it starts.

![system](docs/img/system.png)

The worlds sit close together, and the most frequent shot is an **overview** with every world in one frame, each named with its live numbers. Every ship is linked to every resource its process really uses: bolts fly to it from the star (CPU), the rings (RAM), the busiest moon (disk I/O) and the gate (network), in short bursts in that resource's colour. The director visits the worlds one by one: overview, star, planet, ring plane, each moon, gate, zenith, then around again.

**Take over** with `camera = both`:
- Move the pointer over bare desktop to steer. Left and right orbit the camera, up and down tilt it.
- Scroll to zoom, from the whole system down to a moon's surface.
- Click a world to fly to it.
- Rest the pointer on a world and the camera leans in.

The director holds the camera by default (`camera = director`): clicking a world asks it to cut to that world's shot, and scrolling zooms. Set `camera = both` to steer yourself (the director takes back over 20 s after you stop) or `camera = manual` to keep it. `camera_speed` (0.25 – 3) sets how fast the director glides and cuts; `speed` sets the pace of everything. Steering needs the helper extension, which tells the wallpaper whether the pointer is over the desktop or over an app.

The **system map** (a top-down view of the real system: orbits, the belt, every world, every ship as a dot in its kind's colour, the camera with its field of view, and what the director is filming), the **status console** and the **war report** are floating panels. Each stays in the corner you choose (settings app, **Performance → Panel positions**, or `map_corner`, `console_corner`, `report_corner` and `*_screen` in the config). Defaults: map top-left of the left-most monitor, console top-right and war report bottom-left of the right-most. Panels sharing a corner stack, keep clear of the desktop icons and stay inside one monitor. World labels flip their leader line the other way before they would cross a monitor edge. On a small screen (under about 900 px high) the status shows its short form until you rest the pointer on it.

**Hover** over any ship, defender, moon, the star (a CPU core sector) or the planet (memory) to see what it really is:

![hover](docs/img/hover.png)

## Visual only. Read-only. No root.

ascii-orbit **never kills, renices or signals any process**. "Kills" are animations of what really happened. The "if kill ..." lines are hints for you, nothing more.

It only reads `/proc` and makes no network connections. It never reads command lines, because they can contain passwords and tokens. A small GNOME Shell helper extension shares the pointer position and the fullscreen and lock state with it. That helper is reachable only on your own session bus.

Process names and remote IPs appear on screen. Before you share your screen, run `ascii-orbit privacy ips`, which masks IPs. `ascii-orbit privacy full` also hides other users' process names.

## Install (Ubuntu 24.04 – 26.04, GNOME)

From a release:

```sh
tar xzf ascii-orbit-*-linux-$(uname -m).tar.gz && cd ascii-orbit-*/
./install.sh
```

Or from source, after installing [Rust](https://rustup.rs) and running `sudo apt install libdbus-1-dev pkg-config`:

```sh
git clone https://github.com/rakibulx33/ascii-orbit-live-wallpaper && cd ascii-orbit-live-wallpaper
./install.sh          # builds, installs to ~/.local/bin, starts, enables autostart
```

The installer does the following:
- copies the binary to `~/.local/bin`
- copies the helper extension to `~/.local/share/gnome-shell/extensions/`
- installs the settings window (if python3-gi and libadwaita are present)
- enables autostart
- starts the wallpaper

Log out and back in once so GNOME loads the extension. With the `.deb`, run `ascii-orbit autostart on` after installing.

```sh
ascii-orbit settings          # settings window
ascii-orbit status            # running?, fps, its own CPU/RAM, hints
ascii-orbit off | on | toggle
ascii-orbit privacy off|ips|full
ascii-orbit set speed 1.5     # change any setting live (camera_speed, camera, nebula, ...)
ascii-orbit uninstall         # removes everything it installed
```

## Settings

Run `ascii-orbit settings` (or open **ascii-orbit Settings** from the app grid) for colours, motion, frame rate, privacy and start/stop. Changes apply live. Needs `python3-gi` and `gir1.2-adw-1` (preinstalled on Ubuntu Desktop). Everything is stored in `~/.config/ascii-orbit/config`; you can edit it by hand and apply with `ascii-orbit reload`.

![Settings window](docs/img/settings.png)

## Cost

Measured on a 12-core Intel laptop with two 1080p monitors:

| | Python predecessor | ascii-orbit (Rust) |
|---|---|---|
| CPU, idle desktop | 4.4% (15 fps) | ~1.5–2% (15 fps) |
| RAM (RSS / unique PSS) | 136 MB | 74 MB / 28 MB, mostly the Mesa GL driver |
| Binary | | 1.6 MB, no runtime dependencies beyond system libs |
| One `/proc` scan (415 processes) | | ~3 ms per second |
| Simulation tick (48 ships) | 75 µs | 3.5 µs |

It renders nothing while the screen is locked or idle, during the overview, or when every monitor is fullscreen. With one monitor fullscreen it drops to its idle frame rate. On battery it caps at 12 fps. On hybrid-GPU laptops it stays on the integrated GPU.

## Works without

| Missing | What happens |
|---|---|
| The helper extension | Hover only works over the desktop. Pausing uses X11 fullscreen hints. Everything else works. |
| Membership in the `input` group (most users) | Click shockwaves are off. Motion wake uses pointer polling instead. |
| UPower | It assumes AC power. |
| Root | Other users' processes show partial info: no I/O, no socket owner. |

It needs X11 or Xwayland (on by default in GNOME) and OpenGL 3.3. Flatpak and Snap are not supported because their sandboxes hide the host's `/proc` and the desktop window layer.

## FAQ

**Why is `gnome-shell` a HOG?** It is using CPU, usually because it is compositing video or animations. The wallpaper shows the truth, including about the desktop itself.

**My machine is idle but it says WAR.** Look at the HUD. Usual causes are high memory use, swap activity, or a burst of I/O stalls (`psi`). Hover the star and the planet for numbers.

**Does it slow my computer down?** See *Cost*. Its own usage appears at the bottom of the HUD as `observer (self)`.

## Development

```sh
cargo test                                   # parsers, classifier, war logic, HUD, determinism
ascii-orbit record /tmp/live.jsonl 90        # capture live data
tools/stress.sh all                          # harmless named threats: cpu, mem, zombies, listener, io
ascii-orbit --snap out.png --replay tests/fixtures/war.jsonl --until war+20 --ptr 276,712
ascii-orbit --snap out.png --shot ringplane                  # any director shot
ascii-orbit --snap out.png --cam 0.8,0.4,9 --focus star      # yaw,pitch (rad), distance
ascii-orbit --snap out.png --layout 1920x1080,2560x1440+1920+0*   # render for any monitor setup
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## License

GPL-3.0-or-later. The glyph atlas is rendered from JetBrains Mono (Apache-2.0); see `assets/README.md`.
