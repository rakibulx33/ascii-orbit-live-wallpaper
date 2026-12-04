# Contributing

Bug reports and ideas are welcome.

## Reporting a bug

Please include:
- the output of `ascii-orbit status`
- your Ubuntu version, GNOME version (`gnome-shell --version`) and GPU
- whether you use Wayland or X11

If the bug depends on what your system was doing, add a short recording: `ascii-orbit record /tmp/bug.jsonl 60`. Run `ascii-orbit privacy full` first if the process names are private.

## Working on it

```sh
sudo apt install libdbus-1-dev pkg-config
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
cargo run --release                      # run in the foreground (stop any running copy first: ascii-orbit off)
tools/stress.sh all                      # give it something to fight
```

## Rules of the house

1. **Visual only.** Never kill, renice or signal another process. Never read `/proc/<pid>/cmdline` or `environ`.
2. **Stay cheap.** Check `stats.json` before and after your change. The calm desktop should stay near 1% CPU.
3. **Keep the sim deterministic.** `sim.rs` must not read the clock or the OS. Feed it data through `Snapshot`.
4. **Degrade, don't crash.** The extension, `/dev/input`, UPower and other users' `/proc` entries can all be missing.
5. Add a test for logic you change: parsers against `tests/fixtures/proc`, war behaviour with snapshot sequences (see `sim.rs` tests).

By contributing you agree your work is licensed under GPL-3.0-or-later.
