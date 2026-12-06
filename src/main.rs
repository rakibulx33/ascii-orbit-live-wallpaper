//! ascii-orbit: a live ASCII wallpaper where your computer is a planet at war.
//!
//! Planet core = CPU, rings = RAM/swap, moons = disks, atmosphere = network.
//! Enemy ships are real resource-hungry, zombie, stuck or network-suspicious
//! processes; the bigger their hunger, the bigger the ship. Defenders are the
//! OS's own resource management. Visual only: nothing is ever killed.

mod brain;
mod broker;
mod cam;
mod config;
mod draw;
mod feed;
mod gfx;
mod input;
mod panels;
mod platform;
mod sim;

use feed::Kind;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const HELP: &str = "\
ascii-orbit: your computer as a solar system at war (live ASCII wallpaper)

usage:
  ascii-orbit                  run as wallpaper (single instance)
  ascii-orbit on | off | toggle
  ascii-orbit status           running?, fps, own CPU and RAM, environment hints
  ascii-orbit settings         open the settings window
  ascii-orbit reload           re-read ~/.config/ascii-orbit/config
  ascii-orbit set KEY VALUE    change one setting live, e.g. set speed 1.5,
                               set camera_speed 0.5, set camera both
  ascii-orbit privacy off|ips|full
  ascii-orbit autostart on|off start with your session (no root)
  ascii-orbit dump             print one live system snapshot as JSON
  ascii-orbit uninstall [--yes]

dev / screenshots:
  --snap out.png [--replay f.jsonl] [--until war+30|calm|120] [--seed N] [--ptr X,Y] [--t S]
         [--shot tour|ringplane|battle|topdown|starclose|gatewatch|moonfly|pullback]
         [--cam YAW,PITCH,DIST [--focus planet|star|gate|moon]]
         [--layout 1920x1080*,2560x1440+1920+120]   pretend to have these monitors
  record f.jsonl [SECS]        sample live data headless (for --replay, bug reports)
";

static QUIT: AtomicBool = AtomicBool::new(false);
static RELOAD: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(sig: libc::c_int) {
    if sig == libc::SIGHUP {
        RELOAD.store(true, Ordering::Relaxed);
    } else {
        QUIT.store(true, Ordering::Relaxed);
    }
}

fn state_dir() -> PathBuf {
    config::dir("XDG_STATE_HOME", ".local/state").join("ascii-orbit")
}
fn cache_dir() -> PathBuf {
    config::dir("XDG_CACHE_HOME", ".cache").join("ascii-orbit")
}
fn lock_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) => PathBuf::from(d).join("ascii-orbit.lock"),
        None => {
            std::env::temp_dir().join(format!("ascii-orbit-{}.lock", unsafe { libc::getuid() }))
        }
    }
}

#[derive(Default)]
struct Opts {
    snap: Option<String>,
    replay: Option<String>,
    until: Option<String>,
    seed: Option<u64>,
    ptr: Option<(f32, f32)>,
    t: Option<f32>,
    /// snapshot camera: a director shot name, or yaw,pitch,dist around a body
    shot: Option<String>,
    cam: Option<(f32, f32, f32)>,
    focus: Option<String>,
    /// snapshot monitor setup, e.g. `1920x1080,2560x1440` (see Layout::parse)
    layout: Option<String>,
}

fn parse_opts(a: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = a.iter();
    while let Some(k) = it.next() {
        let mut v = || it.next().cloned().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--snap" => o.snap = Some(v()?),
            "--replay" => o.replay = Some(v()?),
            "--until" => o.until = Some(v()?),
            "--seed" => o.seed = Some(v()?.parse().map_err(|_| "--seed N")?),
            "--t" => o.t = Some(v()?.parse().map_err(|_| "--t SECONDS")?),
            "--shot" => o.shot = Some(v()?),
            "--focus" => o.focus = Some(v()?),
            "--layout" => o.layout = Some(v()?),
            "--cam" => {
                let s = v()?;
                let p: Vec<f32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
                let [y, p, d] = p[..] else {
                    return Err("--cam YAW,PITCH,DIST (radians, radians, world units)".into());
                };
                o.cam = Some((y, p, d));
            }
            "--ptr" => {
                let s = v()?;
                let (x, y) = s.split_once(',').ok_or("--ptr X,Y")?;
                o.ptr = Some((
                    x.parse().map_err(|_| "--ptr X,Y")?,
                    y.parse().map_err(|_| "--ptr X,Y")?,
                ));
            }
            _ => return Err(format!("unknown option {k}\n\n{HELP}")),
        }
    }
    Ok(o)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.first().map(String::as_str) {
        Some("on") => cmd_on(),
        Some("off") => cmd_signal(libc::SIGTERM, "stopped"),
        Some("toggle") => {
            if running_pid().is_some() {
                cmd_signal(libc::SIGTERM, "stopped")
            } else {
                cmd_on()
            }
        }
        Some("settings") => cmd_settings(),
        Some("reload") => cmd_signal(libc::SIGHUP, "reloaded"),
        Some("set") => match (a.get(1), a.get(2)) {
            (Some(k), Some(v)) => config::set(k, v).map_err(|e| e.to_string()).and_then(|_| {
                if running_pid().is_some() {
                    cmd_signal(libc::SIGHUP, &format!("{k} = {v}"))
                } else {
                    Ok(())
                }
            }),
            _ => Err(
                "usage: ascii-orbit set KEY VALUE   (e.g. set speed 1.5, set camera_speed 0.5)"
                    .into(),
            ),
        },
        Some("status") => cmd_status(),
        Some("privacy") => match a.get(1).map(String::as_str) {
            Some(m @ ("off" | "ips" | "full")) => config::set("privacy", m)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    if running_pid().is_some() {
                        cmd_signal(libc::SIGHUP, "privacy set")
                    } else {
                        Ok(())
                    }
                }),
            _ => Err("usage: ascii-orbit privacy off|ips|full".into()),
        },
        Some("dump") => cmd_dump(),
        Some("autostart") => match a.get(1).map(String::as_str) {
            Some("on") => cmd_autostart(true),
            Some("off") => cmd_autostart(false),
            _ => Err("usage: ascii-orbit autostart on|off".into()),
        },
        Some("record") => match a.get(1) {
            Some(f) => cmd_record(f, a.get(2).and_then(|v| v.parse().ok()).unwrap_or(60)),
            None => Err("usage: ascii-orbit record FILE.jsonl [SECS]".into()),
        },
        Some("uninstall") => cmd_uninstall(a.iter().any(|x| x == "--yes")),
        Some("-h" | "--help" | "help") => {
            print!("{HELP}");
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("ascii-orbit {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => parse_opts(&a).and_then(|o| if o.snap.is_some() { snap(o) } else { run(o) }),
    };
    if let Err(e) = r {
        eprintln!("ascii-orbit: {e}");
        std::process::exit(1);
    }
}

// ------------------------------------------------------------------ commands

fn running_pid() -> Option<i32> {
    let f = fs::File::open(lock_path()).ok()?;
    use std::os::fd::AsRawFd;
    // SAFETY: flock on an fd we own.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
        return None;
    }
    fs::read_to_string(lock_path()).ok()?.trim().parse().ok()
}

fn cmd_on() -> Result<(), String> {
    if let Some(p) = running_pid() {
        println!("already running, pid {p}");
        return Ok(());
    }
    let _ = fs::create_dir_all(cache_dir());
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cache_dir().join("orbit.log"))
        .map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(exe);
    c.stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    // SAFETY: setsid in the child only detaches it from our terminal.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().map_err(|e| e.to_string())?;
    println!("started");
    Ok(())
}

fn cmd_signal(sig: i32, what: &str) -> Result<(), String> {
    match running_pid() {
        Some(p) => {
            unsafe { libc::kill(p, sig) };
            println!("{what} (pid {p})");
            Ok(())
        }
        None => {
            println!("not running");
            Ok(())
        }
    }
}

fn proc_cpu_rss(pid: i32) -> Option<(f64, u64)> {
    let ticks = || -> Option<u64> {
        let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let p = feed::parse_pid_stat(&s)?;
        Some(p.ticks)
    };
    let a = ticks()?;
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs(3));
    let b = ticks()?;
    let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let rss = fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()?
        .lines()
        .find_map(|l| {
            l.strip_prefix("VmRSS:")
                .map(|v| v.trim().trim_end_matches(" kB").parse::<u64>().unwrap_or(0))
        })?;
    Some((
        (b - a) as f64 / clk / t0.elapsed().as_secs_f64() * 100.0,
        rss * 1024,
    ))
}

fn ext_dir() -> PathBuf {
    config::dir("XDG_DATA_HOME", ".local/share")
        .join("gnome-shell/extensions/ascii-orbit-pointer@local")
}

fn settings_script() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = "ascii-orbit-settings.py";
    [
        exe.parent()?.join(name),
        config::dir("XDG_DATA_HOME", ".local/share")
            .join("ascii-orbit")
            .join(name),
        exe.parent()?.join("../../settings").join(name),
        PathBuf::from("/usr/share/ascii-orbit").join(name), // .deb
    ]
    .into_iter()
    .find(|p| p.exists())
}

fn cmd_settings() -> Result<(), String> {
    let s = settings_script().ok_or("settings app not found (run install.sh)")?;
    let st = std::process::Command::new("python3")
        .arg(s)
        .status()
        .map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err("settings app failed".into())
    }
}

fn cmd_status() -> Result<(), String> {
    let pid = running_pid();
    println!(
        "running: {}",
        pid.map(|p| p.to_string()).unwrap_or("no".into())
    );
    if let Ok(s) = fs::read_to_string(cache_dir().join("stats.json")) {
        println!("stats: {}", s.trim());
    }
    if let Some((cpu, rss)) = pid.and_then(proc_cpu_rss) {
        println!("own cost: {cpu:.2}% cpu (3 s), {} ram", sim::bytes(rss));
    }
    println!(
        "session: {}",
        std::env::var("XDG_SESSION_TYPE").unwrap_or("?".into())
    );
    let ext = ext_dir().exists()
        || PathBuf::from("/usr/share/gnome-shell/extensions/ascii-orbit-pointer@local").exists();
    if !ext {
        println!(
            "hint: shell extension not installed: hover, fullscreen/lock pause work only partly (run install.sh)"
        );
    }
    let m = input::Mice::new();
    if m.denied {
        println!(
            "hint: no access to /dev/input: click shockwaves are off (optional: join the 'input' group)"
        );
    }
    Ok(())
}

fn cmd_dump() -> Result<(), String> {
    let mut s = feed::Sampler::new();
    s.privacy = config::load().privacy;
    s.sample();
    std::thread::sleep(Duration::from_millis(1000));
    let t0 = Instant::now();
    let snap = s.sample();
    let cost = t0.elapsed();
    println!(
        "{}",
        serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?
    );
    eprintln!(
        "sample took {:.2} ms ({} processes)",
        cost.as_secs_f64() * 1e3,
        snap.nprocs
    );
    Ok(())
}

fn autostart_path() -> PathBuf {
    config::dir("XDG_CONFIG_HOME", ".config").join("autostart/ascii-orbit.desktop")
}

fn cmd_autostart(on: bool) -> Result<(), String> {
    let p = autostart_path();
    if !on {
        let _ = fs::remove_file(&p);
        println!("autostart off");
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=ASCII Orbit wallpaper\n\
         Comment=Your computer as a planet at war: live ASCII wallpaper\nExec={}\n\
         X-GNOME-Autostart-Delay=3\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        exe.display()
    );
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(&p, entry).map_err(|e| e.to_string())?;
    println!("autostart on: {}", p.display());
    Ok(())
}

fn cmd_record(path: &str, secs: u32) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{path}: {e}"))?;
    let mut s = feed::Sampler::new();
    s.privacy = config::load().privacy;
    s.sample();
    for i in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        let snap = s.sample();
        let line = serde_json::to_string(&snap).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())?;
        eprint!("\r{}/{secs}s  hostiles {}   ", i + 1, snap.hostiles.len());
    }
    eprintln!();
    Ok(())
}

fn cmd_uninstall(yes: bool) -> Result<(), String> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let exe = std::env::current_exe().ok();
    let mut targets: Vec<PathBuf> = vec![
        autostart_path(),
        ext_dir(),
        config::dir("XDG_DATA_HOME", ".local/share").join("ascii-orbit"),
        config::dir("XDG_DATA_HOME", ".local/share")
            .join("applications/ascii-orbit-settings.desktop"),
        config::path()
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default(),
        state_dir(),
        cache_dir(),
    ];
    if let Some(e) = exe.filter(|e| e.starts_with(home.join(".local/bin"))) {
        targets.push(e);
    }
    targets.retain(|p| p.exists());
    println!("This stops the wallpaper, disables the shell extension and deletes:");
    for p in &targets {
        println!("   {}", p.display());
    }
    if !yes {
        print!("Proceed? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut l = String::new();
        let _ = std::io::stdin().lock().read_line(&mut l);
        if l.trim().to_lowercase() != "y" {
            println!("cancelled");
            return Ok(());
        }
    }
    if running_pid().is_some() {
        cmd_signal(libc::SIGTERM, "stopped")?;
        std::thread::sleep(Duration::from_millis(400));
    }
    let _ = std::process::Command::new("gnome-extensions")
        .args(["disable", "ascii-orbit-pointer@local"])
        .status();
    for p in targets {
        let _ = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
    }
    println!("uninstalled. The extension leaves GNOME Shell's memory at the next login.");
    Ok(())
}

// ------------------------------------------------------------------ the wallpaper

#[derive(Clone)]
struct Geo {
    w: f32,
    h: f32,
    /// centre of the picture: the primary monitor's work area, minus the desktop-icon column
    c0: (f32, f32),
    /// the height the camera fits the picture to: the primary monitor's, or less for a
    /// narrow (portrait) one, so every world fits sideways too
    ph: f32,
    sc: i32,
    cols: i32,
    rows: i32,
    /// work areas and the primary, canvas px: where panels may stand
    works: Vec<panels::R>,
    primary: usize,
    /// monitor rectangles, canvas px
    mons: Vec<panels::R>,
}

fn geometry(l: &platform::Layout) -> Geo {
    let p = l.works[l.primary];
    let pm = l.mons[l.primary];
    let sc = if pm.h >= 2000 { 2 } else { 1 };
    let (cw, ch) = (gfx::CELL.0 * sc, gfx::CELL.1 * sc);
    let r = |q: &platform::Rect| (q.x as f32, q.y as f32, q.w as f32, q.h as f32);
    // the left 8% of the primary monitor belongs to the desktop icons
    let left = p.w as f32 * 0.08;
    Geo {
        w: l.canvas.w as f32,
        h: l.canvas.h as f32,
        c0: (
            p.x as f32 + left + (p.w as f32 - left) * 0.5,
            p.y as f32 + p.h as f32 * 0.5,
        ),
        ph: (p.h as f32).min(p.w as f32 * 9.0 / 16.0),
        sc,
        cols: l.canvas.w / cw,
        rows: l.canvas.h / ch,
        works: l.works.iter().map(r).collect(),
        primary: l.primary,
        mons: l.mons.iter().map(r).collect(),
    }
}

/// Rotate a colour's hue by `a` radians, keeping its brightness (rotation about the grey axis).
fn hue_shift(c: [f32; 3], a: f32) -> [f32; 3] {
    let (co, si) = (a.cos(), a.sin());
    let k = (1.0 - co) / 3.0;
    let q = si * (1.0f32 / 3.0).sqrt();
    let (d, p, m) = (co + k, k + q, k - q);
    [
        c[0] * d + c[1] * m + c[2] * p,
        c[0] * p + c[1] * d + c[2] * m,
        c[0] * m + c[1] * p + c[2] * d,
    ]
    .map(|x| x.clamp(0.0, 1.0))
}

/// Planet colours shift with machine health: configured colours when healthy,
/// toward ember and blood red as pressure climbs.
fn tint(base: [[f32; 3]; 3], stress: f32) -> [[f32; 3]; 3] {
    const HOT: [[f32; 3]; 3] = [[1.0, 0.72, 0.35], [0.95, 0.40, 0.16], [0.55, 0.09, 0.07]];
    let k = stress.clamp(0.0, 1.0) * 0.75;
    let mut out = base;
    for (o, h) in out.iter_mut().zip(HOT) {
        for i in 0..3 {
            o[i] += (h[i] - o[i]) * k;
        }
    }
    out
}

fn palette() -> [[f32; 3]; 16] {
    [
        [0.0, 0.0, 0.0],
        [0.45, 0.75, 0.85],
        [0.75, 0.97, 1.0],
        [1.0, 0.35, 0.25],
        [1.0, 0.6, 0.35],
        [0.55, 0.9, 1.0],
        [1.0, 0.45, 0.55],
        [1.0, 0.62, 0.28],
        [0.55, 1.0, 0.35],
        [1.0, 0.82, 0.3],
        [0.95, 0.35, 1.0],
        [0.55, 0.62, 0.5],
        [0.65, 0.5, 1.0],
        [0.65, 0.85, 1.0],
        [0.35, 0.5, 0.65],
        [1.0, 0.85, 0.2],
    ]
}

/// What the camera needs to know from the loop each frame.
struct Steer {
    /// pointer as a joystick (-1..1, -1..1) while the user steers
    user: Option<(f32, f32)>,
    mood: cam::Mood,
    /// slower camera drift when idle / on battery / behind a fullscreen app
    pace: f32,
    /// live process count (comets mark bursts of new processes)
    procs: u32,
}

struct Comet {
    born: f32,
    from: cam::V3,
    vel: cam::V3,
}

const COMET_LIFE: f32 = 5.0;

struct Scene {
    clock: f32,
    ptr: (f32, f32),
    ptr_amt: f32,
    trail: VecDeque<[f32; 3]>,
    last_trail: f32,
    pulse: [f32; 3],
    /// planet rotation angle about its own axis, and the ring particles' clock
    spin_ang: f32,
    ring_t: f32,
    /// config `speed` and `spin` multipliers
    speed_mul: f32,
    spin_mul: f32,
    txt: [i32; 200],
    /// camera zoom: wheel-set level x hover dwell, eased (> 1 = closer)
    zoom: f32,
    zoom_user: f32,
    /// memory pressure 0..1, eased: tints the planet (RAM)
    stress: f32,
    /// CPU pressure 0..1, eased: the star's colour (CPU)
    cpu_stress: f32,
    /// orbital clock of the solar system
    orbit_t: f32,
    rig: cam::Rig,
    world: cam::World,
    cam: cam::Cam,
    comets: Vec<Comet>,
    last_procs: u32,
    /// where the map, console and war report stand (rect px, opacity)
    placer: panels::Placer,
    placed: [(panels::R, f32); 3],
    /// the full status is shown all the time (configured, and it fits this screen)
    console_pinned: bool,
}

impl Scene {
    fn new(g: &Geo, seed: u64) -> Scene {
        let world = cam::World::at(0.0, 0);
        let rig = cam::Rig::new(&world, seed);
        let cam = rig.cam(g.c0, g.ph);
        Scene {
            clock: 0.0,
            ptr: (g.c0.0 + 500.0, g.c0.1 - 120.0),
            ptr_amt: 0.0,
            trail: VecDeque::new(),
            last_trail: 0.0,
            pulse: [0.0, 0.0, -1.0],
            spin_ang: 0.0,
            ring_t: 0.0,
            speed_mul: 1.0,
            spin_mul: 1.0,
            txt: [0; 200],
            zoom: 1.0,
            zoom_user: 1.0,
            stress: 0.0,
            cpu_stress: 0.0,
            orbit_t: 0.0,
            rig,
            world,
            cam,
            comets: Vec::new(),
            last_procs: 0,
            placer: panels::Placer::new(),
            placed: [((0.0, 0.0, 0.0, 0.0), 0.0); 3],
            console_pinned: false,
        }
    }

    /// Smooth the pointer and trail, turn the planet, move the worlds and the camera.
    fn step(&mut self, dt: f32, raw: Option<(f32, f32)>, g: &Geo, st: &Steer, moons: usize) {
        let dt = dt * self.speed_mul;
        self.clock += dt;
        let t = self.clock;
        let (target, amt) = match raw {
            Some(p) => (p, 1.0),
            None => (
                (
                    g.c0.0 + 1500.0 * (0.05 * t + 1.0).sin(),
                    g.c0.1 + 260.0 * (0.083 * t).sin(),
                ),
                0.28,
            ),
        };
        let k = 1.0 - (-dt * 18.0).exp();
        self.ptr.0 += (target.0 - self.ptr.0) * k;
        self.ptr.1 += (target.1 - self.ptr.1) * k;
        self.ptr_amt += (amt - self.ptr_amt) * (1.0 - (-dt * 4.5).exp());
        if t - self.last_trail > 0.025 {
            self.last_trail = t;
            let far = self
                .trail
                .back()
                .is_none_or(|p| (self.ptr.0 - p[0]).hypot(self.ptr.1 - p[1]) > 2.0);
            if far {
                self.trail.push_back([self.ptr.0, self.ptr.1, t]);
            }
        }
        while self.trail.front().is_some_and(|p| t - p[2] > 2.4) || self.trail.len() > 24 {
            self.trail.pop_front();
        }
        // the planet turns on its own axis; the ring particles orbit with it
        let spin = 0.05 * self.spin_mul;
        self.spin_ang = (self.spin_ang + spin * dt).rem_euclid(std::f32::consts::TAU);
        self.ring_t += dt * spin * 10.0;
        // the system and the camera
        self.orbit_t += dt;
        self.world = cam::World::at(self.orbit_t, moons);
        if self.rig.mode == cam::Mode::Director {
            self.rig.direct(st.mood, moons);
        }
        self.rig
            .step(dt, &self.world, st.user, 1.0 / self.zoom.max(0.05), st.pace);
        self.cam = self.rig.cam(g.c0, g.ph);
        // comets: a burst of new processes streaks across the sky
        if st.procs > self.last_procs + 4 && self.last_procs > 0 && self.comets.len() < 2 {
            let h = |k: f32| ((t * 12.9898 + k * 78.233).sin() * 43758.547).fract().abs();
            let a = h(1.0) * std::f32::consts::TAU;
            let from = [a.cos() * 42.0, (h(2.0) - 0.5) * 16.0, a.sin() * 42.0];
            let aim = cam::add(
                cam::add(self.cam.eye, cam::mul(self.cam.fwd, 10.0)),
                [
                    (h(3.0) - 0.5) * 12.0,
                    (h(4.0) - 0.5) * 5.0,
                    (h(5.0) - 0.5) * 12.0,
                ],
            );
            let vel = cam::mul(cam::norm(cam::sub(aim, from)), 16.0);
            // start so that it crosses the aim point mid-life
            let from = cam::sub(aim, cam::mul(vel, COMET_LIFE * 0.5));
            self.comets.push(Comet { born: t, from, vel });
        }
        self.last_procs = st.procs;
        self.comets.retain(|c| t - c.born < COMET_LIFE);
    }

    /// Decide where the map, console and war report stand this frame: the emptiest corner
    /// of any monitor, away from the worlds, ships, labels and the title card.
    fn place(
        &mut self,
        dt: f32,
        g: &Geo,
        s: &sim::Battle,
        cfg: &config::Config,
        ptr: Option<(f32, f32)>,
    ) {
        use panels::{Obstacle, Shape};
        let (cw, ch) = ((gfx::CELL.0 * g.sc) as f32, (gfx::CELL.1 * g.sc) as f32);
        let (c, w) = (&self.cam, &self.world);
        // sizes: the console grows to the full status while hovered or when configured
        let old = self.placed[1].0;
        let hovered = ptr.is_some_and(|p| {
            old.2 > 0.0
                && p.0 >= old.0 - 20.0
                && p.0 <= old.0 + old.2
                && p.1 >= old.1
                && p.1 <= old.1 + old.3
        });
        let pw = g.works[g.primary];
        let max_rows = ((pw.3 - 4.0 * cw) / ch).floor().max(8.0);
        // the full status is a tall column: on a small screen it would bury the picture, so
        // it shows the short console there until the pointer rests on it
        let tall = 34.0f32.min(max_rows) * ch;
        self.console_pinned = cfg.console_full && tall <= pw.3 * 0.68;
        let full = self.console_pinned || hovered;
        let rows = if full { 34.0f32.min(max_rows) } else { 6.0 };
        let has_report = s.caption().iter().any(|l| !l.is_empty());
        let specs = [
            panels::Spec {
                size: (40.0 * cw, draw::MAP_H as f32 * ch),
                active: cfg.hud,
            },
            panels::Spec {
                size: (40.0 * cw, rows * ch),
                active: cfg.hud,
            },
            panels::Spec {
                size: (40.0 * cw, 5.0 * ch),
                active: has_report,
            },
        ];
        // what the panels must stay off
        let mut obs: Vec<Obstacle> = Vec::new();
        let focus = match self.rig.mode {
            cam::Mode::Manual => self.rig.focus,
            cam::Mode::Director => self.rig.focus_body(),
        };
        for b in w.bodies() {
            let Some((x, y, z)) = c.project(w.pos(b)) else {
                continue;
            };
            let r = c.px(cam::World::radius(b), z);
            // the planet's rings reach 2.6 radii; every world also carries a name tag
            let reach = if b == cam::Body::Planet {
                r * 2.4
            } else {
                r * 1.15
            };
            let wt = if b == focus { 1.6 } else { 1.0 };
            obs.push(Obstacle {
                shape: Shape::Circle {
                    x,
                    y,
                    r: reach + cw,
                },
                wt,
            });
            obs.push(Obstacle {
                shape: Shape::Rect((x + r * 0.5, y - r * 0.9 - 5.0 * ch, 24.0 * cw, 6.0 * ch)),
                wt: 0.5,
            });
        }
        for sh in s.ships.iter().filter(|x| x.live()).take(24) {
            obs.push(Obstacle {
                shape: Shape::Circle {
                    x: sh.x,
                    y: sh.y,
                    r: cw * 3.0,
                },
                wt: 0.3,
            });
        }
        if self.rig.since_cut < 5.0 && cfg.shot_titles {
            let (tx, ty) = self.title_at(g);
            obs.push(Obstacle {
                shape: Shape::Rect((tx - 18.0 * cw, ty - ch, 36.0 * cw, 3.0 * ch)),
                wt: 0.8,
            });
        }
        let area = panels::Area {
            works: g.works.clone(),
            primary: g.primary,
            margin: cw * 2.4,
        };
        self.placed = self.placer.update(dt, &area, &specs, &obs);
    }

    /// Where the shot title card stands: low in the middle of the primary monitor.
    fn title_at(&self, g: &Geo) -> (f32, f32) {
        let p = g.works[g.primary];
        let ch = (gfx::CELL.1 * g.sc) as f32;
        (g.c0.0, (g.c0.1 + g.ph * 0.38).min(p.1 + p.3 - 4.0 * ch))
    }

    /// The sim's screen-space view of the planet (the battlefield) and the other worlds.
    fn view(&self, g: &Geo, scale: f32) -> sim::View {
        let (c, w) = (&self.cam, &self.world);
        let (pc, r, zp) = match c.project(w.planet) {
            Some((x, y, z)) => ((x, y), c.px(cam::PLANET_R, z), z),
            None => ((-1e4, -1e4), 1.0, 1.0),
        };
        let cell = ((gfx::CELL.0 * g.sc) as f32, (gfx::CELL.1 * g.sc) as f32);
        let mut v = sim::View::new(g.w, g.h, pc, r, c.to_cam(w.axis), scale, cell);
        // ring basis anchored in the world, so ring features stay put as the camera moves
        let e1 = cam::norm(cam::cross(w.axis, [0.0, 0.0, 1.0]));
        v.e1 = c.to_cam(e1);
        v.e2 = c.to_cam(cam::cross(w.axis, e1));
        v.cols = g.cols as usize;
        v.rows = g.rows as usize;
        // panels: where the placer put the map, console and war report
        for (i, (rect, alpha)) in self.placed.iter().enumerate() {
            v.panels[i] = *rect;
            v.panel_alpha[i] = *alpha;
        }
        v.hud = self.placed[1].0;
        v.map = (self.placed[0].0.0, self.placed[0].0.1);
        v.mons = g.mons.clone();
        v.spin = self.spin_ang;
        let body = |p: cam::V3, rad: f32| match c.project(p) {
            Some((x, y, z)) => (x, y, c.px(rad, z)),
            None => (-1e4, -1e4, 0.0),
        };
        v.star = body(w.star, cam::STAR_R);
        v.gate = body(w.gate, cam::GATE_R);
        v.moon_at = w
            .moons
            .iter()
            .map(|m| match c.project(*m) {
                Some((x, y, z)) => (x, y, (zp - z) * r, c.px(cam::MOON_R, z)),
                None => (-1e4, -1e4, -1e6, 0.0),
            })
            .collect();
        v
    }

    fn frame(
        &self,
        s: &sim::Battle,
        g: &Geo,
        cfg: &config::Config,
        upload: bool,
        bloom2: bool,
    ) -> gfx::Frame {
        let mut trail = [[-1.0f32; 3]; 24];
        for (i, p) in self.trail.iter().enumerate().take(24) {
            trail[i] = *p;
        }
        let v = &s.view;
        let w = &self.world;
        // colours drift slowly around the hue wheel
        let hue = cfg
            .drift
            .map_or(0.0, |p| self.clock * std::f32::consts::TAU / p);
        let snap = &s.snap;
        let mut moons = [[0.0f32; 4]; 4];
        let mut moon_d = [[0.0f32; 4]; 4];
        for (i, p) in w.moons.iter().enumerate().take(4) {
            moons[i] = [p[0], p[1], p[2], 1.0];
            if let Some(m) = s.moons.get(i) {
                let fill = if m.total > 0 {
                    m.used as f32 / m.total as f32
                } else {
                    0.0
                };
                let io = ((1.0 + m.io / 1024.0).log10() / 5.0).clamp(0.0, 1.0);
                moon_d[i] = [fill, io, m.dmg, 0.0];
            }
        }
        let mut comets = [[0.0f32; 4]; 2];
        let mut comet_a = [0.0f32; 2];
        for (i, k) in self.comets.iter().enumerate().take(2) {
            let age = self.clock - k.born;
            let head = cam::add(k.from, cam::mul(k.vel, age));
            let tail = cam::sub(head, cam::mul(cam::norm(k.vel), 5.0));
            if let (Some(h), Some(tl)) = (self.cam.project(head), self.cam.project(tail)) {
                comets[i] = [h.0, h.1, tl.0, tl.1];
                comet_a[i] = sim::smooth(0.0, 0.6, age)
                    * (1.0 - sim::smooth(COMET_LIFE - 1.0, COMET_LIFE, age));
            }
        }
        let net = |b: f32| ((1.0 + b / 1024.0).log10() / 5.0).clamp(0.0, 1.0);
        gfx::Frame {
            t: self.clock,
            spin: self.spin_ang,
            ring_t: self.ring_t,
            strength: cfg.cursor,
            ptr: self.ptr,
            ptr_amt: self.ptr_amt,
            trail,
            pulse: self.pulse,
            pulse_col: cfg.ring,
            c: v.c,
            r: v.r,
            life: s.life(),
            atmo: s.atmo_hit.min(1.0),
            light: self.cam.to_cam(cam::norm(cam::sub(w.star, w.planet))),
            n: v.n,
            e1: v.e1,
            e2: v.e2,
            heat: s.heat,
            scorch: s.scorch,
            bite: s.bite,
            ring: s.ring,
            pal: palette(),
            planet: tint(cfg.planet.map(|c| hue_shift(c, hue)), self.stress),
            ring_col: hue_shift(cfg.ring, hue),
            txt: self.txt,
            txt_org: (
                (self.placed[2].0.0 / (gfx::CELL.0 * g.sc) as f32).round() as i32,
                (self.placed[2].0.1 / (gfx::CELL.1 * g.sc) as f32).round() as i32,
            ),
            txt_amt: 0.9 * self.placed[2].1,
            seed_org: (
                (v.c.0 as i32) / (gfx::CELL.0 * g.sc) - 3,
                (v.c.1 as i32) / (gfx::CELL.1 * g.sc),
            ),
            gain: cfg.intensity * 1.5,
            bloom: cfg.bloom,
            bloom2,
            upload,
            cam: self.cam.clone(),
            star: w.star,
            planet_p: w.planet,
            axis: w.axis,
            gate: w.gate,
            gate_n: w.gate_n,
            moons,
            moon_d,
            comets,
            comet_a,
            cpu: snap.cpu,
            load: self.cpu_stress,
            procs: (snap.nprocs as f32 / 700.0).clamp(0.05, 1.0),
            zomb: (snap.zombies as f32 / 30.0).min(0.35),
            orbits: if cfg.orbit_lines { 1.0 } else { 0.0 },
            nebula: cfg.nebula,
            star_spin: self.orbit_t * 0.02,
            net: [net(snap.net_rx), net(snap.net_tx)],
            objs: self.objects(s, g),
        }
    }

    /// Ships and defenders as 3D hulls. The sim flies them in screen space; here each one is
    /// put back into the world on its pixel's ray, at the depth of the world it lives around
    /// (with a per-ship offset), so they shrink with distance, pass behind planets and are
    /// lit by the star.
    fn objects(&self, s: &sim::Battle, g: &Geo) -> Vec<gfx::Obj> {
        use cam::{add, mul, norm, sub};
        let (c, w, v) = (&self.cam, &self.world, &s.view);
        let pal = palette();
        let depth = |p: cam::V3| c.project(p).map(|q| q.2);
        let dp = depth(w.planet).unwrap_or(10.0);
        let ds = depth(w.star).unwrap_or(dp);
        let dg = depth(w.gate).unwrap_or(dp);
        let cell = (gfx::CELL.1 * g.sc) as f32;
        let place = |x: f32, y: f32, z: f32| {
            let d = c.ray(x, y);
            add(c.eye, mul(d, z / cam::dot(d, c.fwd).max(0.05)))
        };
        // a hull never shrinks below about one cell, so far ships still read
        let rmin = |z: f32| z * cell * 0.6 / c.f;
        let spread = |seed: u32| ((seed.wrapping_mul(2654435761) >> 8) % 1000) as f32 / 500.0 - 1.0;
        let heading = |vx: f32, vy: f32, face: f32| {
            if vx.abs() + vy.abs() < 4.0 {
                mul(c.right, face.signum())
            } else {
                norm(sub(mul(c.right, vx), mul(c.up, vy)))
            }
        };
        let a = s.alpha();
        let lerp = |p: f32, q: f32| p + (q - p) * a;
        let mut out = Vec::with_capacity(gfx::MAX_OBJS);
        for (i, sh) in s.ships.iter().enumerate() {
            if sh.dying > 0.0 || out.len() >= gfx::MAX_OBJS {
                continue;
            }
            if sh.h.kind == Kind::Phantom && (s.t * 2.0 + sh.h.pid as f32).sin() > 0.3 {
                continue; // stuck in I/O: it blinks out
            }
            let home = match sh.h.kind {
                Kind::Hog if v.on_screen(v.star) => ds,
                Kind::Intruder if v.on_screen(v.gate) => dg,
                _ => dp,
            };
            let z = (home + 0.9 * spread(sh.h.pid)).max(1.0);
            let (x, y) = (lerp(sh.px, sh.x), lerp(sh.py, sh.y));
            let tier = sh.tier();
            let r = [0.05f32, 0.065, 0.085, 0.11, 0.14][tier.min(4)].max(rmin(z));
            let len = match sh.h.kind {
                Kind::Hog => 2.2,
                Kind::Leech => 1.4,
                Kind::Miner => 1.7,
                Kind::Intruder => 3.0,
                Kind::Phantom => 1.3,
                Kind::Zombie => 1.0,
            };
            let col = pal[draw::kind_pal(sh.h.kind) as usize];
            let mut flags = 0.0;
            if s.hover == Some(sim::Target::Ship(i)) {
                flags += 1.0;
            }
            if sh.thrust > 0.15 || sh.warp > 0.0 {
                flags += 2.0;
            }
            if sh.scout > 0.0 || sh.h.kind == Kind::Zombie {
                flags += 4.0;
            }
            let hd = heading(sh.vx, sh.vy, sh.face);
            let p = place(x, y, z);
            out.push([
                [p[0], p[1], p[2], r],
                [hd[0], hd[1], hd[2], len],
                [col[0], col[1], col[2], flags],
            ]);
        }
        for (i, d) in s.defs.iter().enumerate() {
            if out.len() >= gfx::MAX_OBJS {
                break;
            }
            let home = if d.kind == sim::DefKind::Scheduler && v.on_screen(v.star) {
                ds
            } else {
                dp
            };
            let z = (home + 0.8 * spread(i as u32 + 7)).max(1.0);
            let (x, y) = (lerp(d.px, d.x), lerp(d.py, d.y));
            let (r, len, col): (f32, f32, [f32; 3]) = match d.kind {
                sim::DefKind::Reaper => (0.09, 1.2, pal[sim::P_DEF_HI as usize]),
                sim::DefKind::SwapBarge => (0.07, 2.2, pal[sim::P_DEF as usize]),
                sim::DefKind::Elevator => (0.05, 1.8, pal[sim::P_DEF as usize]),
                sim::DefKind::Reclaimer => (0.04, 1.0, pal[sim::P_DEF as usize]),
                _ => (0.055, 1.3, pal[sim::P_DEF_HI as usize]),
            };
            let hd = heading(d.vx, d.vy, 1.0);
            let p = place(x, y, z);
            out.push([
                [p[0], p[1], p[2], r.max(rmin(z) * 0.8)],
                [hd[0], hd[1], hd[2], len],
                [col[0], col[1], col[2], 0.0],
            ]);
        }
        out
    }

    /// World labels, the shot title card and the minimap for this frame.
    fn deco(&self, s: &sim::Battle, g: &Geo, cfg: &config::Config) -> sim::Deco {
        use cam::Body;
        let (w, c, snap) = (&self.world, &self.cam, &s.snap);
        let mut d = sim::Deco::default();
        if s.life().fade > 0.5 && cfg.labels != config::Labels::Off {
            // every world on screen is named, whoever holds the camera
            for b in w.bodies() {
                let p = w.pos(b);
                let rad = cam::World::radius(b);
                let Some((x, y, z)) = c.project(p) else {
                    continue;
                };
                // a body hides its own centre: test the point of its limb facing us
                let near = cam::add(p, cam::mul(cam::norm(cam::sub(c.eye, p)), rad * 1.02));
                let hidden = c.occluded(w, near) && cfg.labels != config::Labels::Always;
                if x < 0.0 || y < 0.0 || x > g.w || y > g.h || hidden {
                    continue;
                }
                let (head, sub, pal) = match b {
                    Body::Star => (
                        format!("CPU {:.0}%", snap.cpu * 100.0),
                        format!("{} cores . load {:.1}", snap.ncores, snap.load1),
                        sim::P_HOG_HI,
                    ),
                    Body::Planet => (
                        format!(
                            "RAM {}/{}",
                            sim::bytes(snap.mem_used),
                            sim::bytes(snap.mem_total)
                        ),
                        format!(
                            "cache {} . swap {}",
                            sim::bytes(snap.mem_cache),
                            sim::bytes(snap.swap_used)
                        ),
                        sim::P_DEF_HI,
                    ),
                    Body::Moon(i) => match s.moons.get(i) {
                        Some(m) => (
                            format!("DISK {}", draw::short_path(&m.path)),
                            format!(
                                "{:.0}% full . {}",
                                m.used as f32 / m.total.max(1) as f32 * 100.0,
                                draw::rate(m.io)
                            ),
                            sim::P_MINER,
                        ),
                        None => continue,
                    },
                    Body::Gate => (
                        "NET GATE".to_string(),
                        format!(
                            "in {} . out {}",
                            draw::rate(snap.net_rx),
                            draw::rate(snap.net_tx)
                        ),
                        sim::P_INTRUDER,
                    ),
                    Body::System => continue,
                };
                d.labels.push(sim::Label {
                    x,
                    y,
                    r: c.px(rad, z),
                    head,
                    sub,
                    pal,
                });
            }
        }
        let since = self.rig.since_cut;
        if cfg.shot_titles && self.rig.mode == cam::Mode::Director && since < 5.0 {
            let a = sim::smooth(0.0, 0.6, since) * (1.0 - sim::smooth(3.8, 5.0, since));
            d.title = Some((self.rig.shot.title().to_string(), a));
            d.title_at = self.title_at(g);
        }
        // ---- system map: top-down, star at the centre, 20 world units to the edge
        const MAP_R: f32 = 20.0;
        let m = |p: cam::V3| {
            (
                (p[0] / MAP_R).clamp(-1.0, 1.0),
                (p[2] / MAP_R).clamp(-1.0, 1.0),
            )
        };
        d.orrery_rings = vec![
            (cam::PLANET_ORBIT / MAP_R, b'.'),
            (cam::GATE_ORBIT / MAP_R, b'.'),
            (17.25 / MAP_R, b':'),
        ];
        // ships first (dim dots), worlds on top
        for o in self.objects(s, g).iter().take(s.ships.len()) {
            let (x, z) = m([o[0][0], o[0][1], o[0][2]]);
            let col = o[2];
            let pal = palette()
                .iter()
                .position(|p| *p == [col[0], col[1], col[2]])
                .unwrap_or(sim::P_HUD as usize) as u8;
            d.orrery.push((x, z, b'\'', pal));
        }
        for (i, mp) in w.moons.iter().enumerate() {
            let (x, z) = m(*mp);
            d.orrery
                .push((x, z, if i == 0 { b'.' } else { b',' }, sim::P_MINER));
        }
        for (p, gl, pal) in [
            (w.gate, b'@', sim::P_INTRUDER),
            (w.planet, b'O', sim::P_DEF_HI),
            (w.star, b'*', sim::P_WARN),
        ] {
            let (x, z) = m(p);
            d.orrery.push((x, z, gl, pal));
        }
        let (x, z) = m(c.eye);
        d.orrery_cam = Some((x, z, c.fwd[2].atan2(c.fwd[0])));
        let (mode, focus) = match self.rig.mode {
            cam::Mode::Director => ("DIRECTOR", self.rig.shot.title().to_string()),
            cam::Mode::Manual => ("MANUAL", format!("{:?}", self.rig.focus).to_uppercase()),
        };
        d.orrery_caption = format!("{mode} . {focus}");
        let fb = match self.rig.mode {
            cam::Mode::Manual => self.rig.focus,
            cam::Mode::Director => self.rig.focus_body(),
        };
        d.orrery_focus = (fb != cam::Body::System).then(|| m(w.pos(fb)));
        d
    }

    fn caption(&mut self, s: &sim::Battle, blink: bool) {
        for (i, line) in s.caption().iter().enumerate() {
            let mut l = line.clone();
            if i == 4 && blink && l.len() < 40 {
                l.push('_');
            }
            let bytes = l.as_bytes();
            for c in 0..40 {
                let b = bytes.get(c).copied().unwrap_or(b' ');
                self.txt[i * 40 + c] = if b == b' ' || !b.is_ascii_graphic() {
                    0
                } else {
                    b as i32 - 32
                };
            }
        }
    }
}

fn mood(p: sim::Phase) -> cam::Mood {
    match p {
        sim::Phase::Assemble => cam::Mood::Boot,
        sim::Phase::Calm => cam::Mood::Calm,
        sim::Phase::War => cam::Mood::War,
        sim::Phase::Victory | sim::Phase::Defeat => cam::Mood::End,
    }
}

fn run(o: Opts) -> Result<(), String> {
    // ---- single instance
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path())
        .map_err(|e| e.to_string())?;
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        println!("already running");
        return Ok(());
    }
    lock.set_len(0).ok();
    (&lock)
        .write_all(std::process::id().to_string().as_bytes())
        .ok();
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, on_signal as *const () as libc::sighandler_t) };
    }

    let mut cfg = config::load();
    let mut plat = open_platform(false, cfg.primary_only, None)?;
    let mut g = geometry(&plat.layout);
    let mut gx = gfx::Gfx::new(plat.gl())?;
    gx.alloc(g.cols, g.rows, g.sc);
    let mut overlay = vec![0u8; (g.cols * g.rows * 4) as usize];
    let brain = brain::Brain::load(Some(state_dir().join("brain.json")));
    let mut s = sim::Battle::new(o.seed.unwrap_or_else(|| std::process::id() as u64), brain);
    s.hulls = true;
    // Sampling runs on its own thread: a slow statvfs (sleeping USB disk, dead network
    // mount) or a huge /proc scan must never freeze the animation.
    let priv_cell = Arc::new(AtomicU8::new(cfg.privacy as u8));
    let sample_pause = Arc::new(AtomicBool::new(false));
    let sample_us = Arc::new(AtomicU64::new(0));
    let (tx, rx) = std::sync::mpsc::sync_channel::<feed::Snapshot>(2);
    {
        let (pc, sp, su) = (priv_cell.clone(), sample_pause.clone(), sample_us.clone());
        std::thread::spawn(move || {
            let mut sampler = feed::Sampler::new();
            loop {
                if sp.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                sampler.privacy = feed::Privacy::from_u8(pc.load(Ordering::Relaxed));
                let t = Instant::now();
                let snap = sampler.sample();
                su.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                if tx.send(snap).is_err() {
                    break;
                }
                let spent = t.elapsed();
                std::thread::sleep(Duration::from_secs(1).saturating_sub(spent));
            }
        });
    }
    if let Ok(snap) = rx.recv_timeout(Duration::from_millis(500)) {
        s.feed(snap);
    }
    let mut broker = broker::Broker::new();
    let mut mice = input::Mice::new();
    let mut sc = Scene::new(&g, o.seed.unwrap_or_else(|| std::process::id() as u64));

    let start = Instant::now();
    let mut last_frame = start;
    let mut next_frame = start;
    let mut last_motion = start - Duration::from_secs(99);
    let mut last_raw: Option<(i32, i32)> = None;
    let mut user_at = start - Duration::from_secs(99);
    let mut mouse_at = start;
    let mut fds: Vec<libc::pollfd> = Vec::with_capacity(8);
    let mut ptr_at = start;
    let mut desk_at = start;
    let mut txt_at = start;
    let mut fs_check_at = start;
    let mut x_fullscreen = false;
    let mut stats_at = start + Duration::from_secs(10);
    let mut frames = 0u32;
    let mut cost = [0f32; 3]; // sample, sim+stamp, render+swap (ms, per stats window)
    let mut was_paused = false;
    let mut first = true;
    // hitch telemetry per stats window: late frames, worst frame gap, worst swap
    let mut hitches = 0u32;
    let mut last_period = Duration::ZERO;
    let mut max_gap = Duration::ZERO;
    let mut max_swap = Duration::ZERO;

    while !QUIT.load(Ordering::Relaxed) {
        if RELOAD.swap(false, Ordering::Relaxed) {
            let old = cfg.primary_only;
            cfg = config::load();
            priv_cell.store(cfg.privacy as u8, Ordering::Relaxed);
            if cfg.primary_only != old {
                eprintln!("ascii-orbit: 'monitors' applies after restart");
            }
        }
        let now = Instant::now();
        let paused =
            broker.paused() || (!broker.live && x_fullscreen && plat.layout.mons.len() == 1);
        if was_paused && !paused {
            last_frame = now; // resume without a time jump
        }
        was_paused = paused;
        sample_pause.store(paused, Ordering::Relaxed);
        // ---- governor
        let recent = now.duration_since(last_motion) < Duration::from_secs(4);
        let fps = if paused {
            0.0
        } else {
            let mut f = if recent {
                cfg.fps
            } else {
                match s.phase {
                    sim::Phase::Assemble | sim::Phase::Victory | sim::Phase::Defeat => {
                        cfg.fps.min(30.0)
                    }
                    sim::Phase::War => cfg.fps.min(24.0),
                    sim::Phase::Calm => cfg.idle_fps,
                }
            };
            if broker.any_fullscreen() || x_fullscreen {
                f = f.min(cfg.idle_fps);
            }
            if broker.on_battery {
                f = f.min(if recent {
                    cfg.battery_fps.max(20.0)
                } else {
                    cfg.battery_fps
                });
            }
            f
        };
        // ---- wait for the next frame, a sample, or any input
        // paused: wake every 10 s so the broker can re-ask the shell state
        let mut deadline = now + Duration::from_secs(if paused { 10 } else { 30 });
        if fps > 0.0 {
            deadline = deadline.min(next_frame);
        }
        fds.clear();
        for fd in [plat.fd()]
            .into_iter()
            .chain(broker.fds())
            .chain(if paused { vec![] } else { mice.fds() })
        {
            fds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // round up: a floor would poll(0) and busy-spin through the last millisecond
        let ms = deadline
            .saturating_duration_since(now)
            .as_micros()
            .div_ceil(1000)
            .min(30_000) as i32;
        // SAFETY: fds is a valid pollfd array for the duration of the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        let now = Instant::now();

        if plat.events(cfg.primary_only) {
            g = geometry(&plat.layout);
            gx.alloc(g.cols, g.rows, g.sc);
            overlay = vec![0u8; (g.cols * g.rows * 4) as usize];
            first = true;
        }
        broker.pump();
        broker.changed = false;
        if !paused {
            let (moved, pressed, wheel) = mice.read();
            if moved {
                last_motion = now;
                mouse_at = now;
            }
            // wheel zoom only while the pointer is over bare desktop (never steal app scrolls)
            if wheel != 0 && broker.live && broker.desk {
                sc.zoom_user = (sc.zoom_user * 1.12f32.powi(wheel)).clamp(cfg.zoom.0, cfg.zoom.1);
                if cfg.manual {
                    sc.rig.mode = cam::Mode::Manual;
                    user_at = now;
                }
            }
            if pressed
                && broker.live
                && broker.desk
                && let Some(p) = last_raw
            {
                let c = plat.layout.canvas;
                let (x, y) = ((p.0 - c.x) as f32, (p.1 - c.y) as f32);
                // click a world to fly to it; click empty space for a shockwave
                match cam::pick(&sc.cam, &sc.world, x, y) {
                    Some(b) if cfg.manual => {
                        sc.rig.focus_on(b);
                        user_at = now;
                    }
                    // director only: the click asks the director for that world's shot
                    Some(b) => sc.rig.request(b),
                    _ if cfg.clicks => sc.pulse = [x, y, sc.clock],
                    _ => {}
                }
                last_motion = now;
            }
        }
        if !broker.live && now >= fs_check_at {
            fs_check_at = now + Duration::from_secs(2);
            x_fullscreen = plat.active_fullscreen();
        }
        if paused {
            continue;
        }
        // ---- live data, once per second (only the newest: stale ones after a pause are skipped)
        if let Some(snap) = rx.try_iter().last() {
            s.feed(snap);
        }
        cost[0] += sample_us.swap(0, Ordering::Relaxed) as f32 / 1e3;
        if fps <= 0.0 || now < next_frame {
            continue;
        }
        // fixed cadence: add the period instead of restarting from `now` (that drifts),
        // but never try to catch up on frames already missed
        let period = Duration::from_secs_f32(1.0 / fps);
        next_frame += period;
        if next_frame < now {
            next_frame = now + period;
        }
        let gap = now.duration_since(last_frame);
        // late = more than two periods, measured against the slower of this frame's and the
        // last one's pace (switching 15 -> 30 fps is not a hitch)
        if !first && gap > period.max(last_period) * 2 && gap < Duration::from_secs(5) {
            hitches += 1;
        }
        last_period = period;
        max_gap = max_gap.max(gap.min(Duration::from_secs(5)));
        // ---- frame
        let dt = now.duration_since(last_frame).as_secs_f32().min(0.1);
        last_frame = now;
        // ask the shell for the pointer only while it can have moved: with evdev mice we
        // know when it does (plus a 1 s backstop); otherwise every frame
        if broker.live
            && (!mice.live()
                || now.duration_since(mouse_at) < Duration::from_millis(600)
                || now >= ptr_at)
        {
            ptr_at = now + Duration::from_secs(1);
            broker.poll_pointer();
        }
        let root_ptr = if broker.live {
            broker.ptr
        } else {
            plat.pointer()
        };
        if let Some(p) = root_ptr {
            if last_raw.is_some_and(|q| q != p) {
                last_motion = now;
                // moving over bare desktop takes the camera from the director
                if broker.live && broker.desk && cfg.manual {
                    sc.rig.mode = cam::Mode::Manual;
                    user_at = now;
                }
                if broker.live && now >= desk_at {
                    desk_at = now + Duration::from_millis(200);
                    broker.ask_desktop(p.0, p.1);
                }
            }
            last_raw = Some(p);
        }
        let canvas = plat.layout.canvas;
        let raw = root_ptr.map(|p| ((p.0 - canvas.x) as f32, (p.1 - canvas.y) as f32));
        let active = now.duration_since(last_motion) < Duration::from_secs(10);
        let hover_ok = active && (!broker.live || broker.desk);
        // hover zoom: rest the pointer on a world and the camera leans in
        let still = now.duration_since(last_motion) > Duration::from_millis(1200);
        let on_world = raw.is_some_and(|p| cam::pick(&sc.cam, &sc.world, p.0, p.1).is_some());
        let dwell = if still && on_world && (!broker.live || broker.desk) {
            1.25
        } else {
            1.0
        };
        let za = 1.0 - (-dt * 2.0).exp();
        sc.zoom += (sc.zoom_user * dwell - sc.zoom) * za;
        // each world shows its own pressure: RAM tints the planet, CPU colours the star
        let ease = 1.0 - (-dt * 1.2).exp();
        let sn = &s.snap;
        let mem = sim::smooth(0.70, 0.97, sn.mem_frac()).max(sim::smooth(5.0, 40.0, sn.psi_mem));
        let cpu = sim::smooth(0.5, 1.0, sn.cpu)
            .max(sim::smooth(1.0, 2.0, sn.load1 / sn.ncores.max(1) as f32))
            .max(sim::smooth(10.0, 60.0, sn.psi_cpu));
        sc.stress += (mem - sc.stress) * ease;
        sc.cpu_stress += (cpu - sc.cpu_stress) * ease;
        (s.speed, s.console_full) = (cfg.speed, cfg.console_full);
        (sc.speed_mul, sc.spin_mul) = (cfg.speed, cfg.spin);
        sc.rig.speed = cfg.camera_speed;
        // the director takes the camera back after 20 s without the user
        let idle_user = now.duration_since(user_at) > Duration::from_secs(20);
        if sc.rig.mode == cam::Mode::Manual && (idle_user || !cfg.manual) && cfg.director {
            sc.rig.mode = cam::Mode::Director;
            sc.zoom_user = 1.0;
        }
        let steering = sc.rig.mode == cam::Mode::Manual
            && now.duration_since(user_at) < Duration::from_secs(3);
        let steer = Steer {
            user: raw.filter(|_| steering).map(|p| {
                (
                    ((p.0 - g.c0.0) / (g.ph * 0.8)).clamp(-1.0, 1.0),
                    ((p.1 - g.c0.1) / (g.ph * 0.5)).clamp(-1.0, 1.0),
                )
            }),
            mood: mood(s.phase),
            pace: if recent { 1.0 } else { 0.7 },
            procs: s.snap.nprocs,
        };
        sc.step(dt, raw, &g, &steer, s.moons.len());
        sc.place(dt, &g, &s, &cfg, raw);
        s.console_full = sc.console_pinned;
        s.set_view(sc.view(&g, s.life().scale));
        s.set_hover(if hover_ok { raw } else { None });
        s.deco = sc.deco(&s, &g, &cfg);
        let t_sim = Instant::now();
        let ticks = s.step(dt);
        let upload = ticks > 0 || first;
        if upload {
            s.stamp(&mut overlay, cfg.hud);
        }
        cost[1] += t_sim.elapsed().as_secs_f32() * 1e3;
        if now >= txt_at {
            txt_at = now + Duration::from_millis(250);
            sc.caption(
                &s,
                (now.duration_since(start).as_millis() / 500).is_multiple_of(2),
            );
        }
        let f = sc.frame(&s, &g, &cfg, upload, !broker.on_battery);
        let t_gl = Instant::now();
        gx.render(&f, &overlay, plat.size.0, plat.size.1);
        let t_swap = Instant::now();
        plat.swap();
        max_swap = max_swap.max(t_swap.elapsed());
        cost[2] += t_gl.elapsed().as_secs_f32() * 1e3;
        first = false;
        frames += 1;
        if now >= stats_at {
            let span = 10.0 + now.duration_since(stats_at).as_secs_f32();
            stats_at = now + Duration::from_secs(10);
            let per = |c: f32, n: f32| (c / n.max(1.0) * 100.0).round() / 100.0;
            let ms = [
                per(cost[0], span),
                per(cost[1], frames as f32),
                per(cost[2], frames as f32),
                (gx.take_gpu_ms() * 100.0).round() / 100.0,
            ];
            let hitch = (hitches, max_gap, max_swap);
            write_stats(&s, &broker, &mice, frames as f32 / span, fps, ms, hitch);
            (hitches, max_gap, max_swap) = (0, Duration::ZERO, Duration::ZERO);
            frames = 0;
            cost = [0.0; 3];
        }
    }
    s.brain.save();
    Ok(())
}

/// Mesa first; if that fails (e.g. NVIDIA-only), re-exec once with any GPU vendor.
fn open_platform(
    headless: bool,
    primary_only: bool,
    fake: Option<platform::Layout>,
) -> Result<platform::Platform, String> {
    match platform::Platform::open(headless, primary_only, fake) {
        Ok(p) => Ok(p),
        Err(e) if std::env::var_os("ASCII_ORBIT_ANY_GPU").is_none() => {
            eprintln!("ascii-orbit: {e}; retrying with any GPU vendor");
            use std::os::unix::process::CommandExt;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let err = std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env_remove("__EGL_VENDOR_LIBRARY_FILENAMES")
                .env("ASCII_ORBIT_ANY_GPU", "1")
                .exec();
            Err(err.to_string())
        }
        Err(e) => Err(e),
    }
}

fn write_stats(
    s: &sim::Battle,
    b: &broker::Broker,
    m: &input::Mice,
    fps: f32,
    target: f32,
    ms: [f32; 4],
    hitch: (u32, Duration, Duration),
) {
    let j = serde_json::json!({
        "ms_sample_per_s": ms[0],
        "ms_sim_per_frame": ms[1],
        "ms_gl_per_frame": ms[2],
        "ms_gpu_per_frame": ms[3],
        "hitches": hitch.0,
        "max_gap_ms": (hitch.1.as_secs_f32() * 1e4).round() / 10.0,
        "max_swap_ms": (hitch.2.as_secs_f32() * 1e4).round() / 10.0,
        "pid": std::process::id(),
        "fps": (fps * 10.0).round() / 10.0,
        "target_fps": target,
        "extension": b.live,
        "on_battery": b.on_battery,
        "mice_access": !m.denied,
        "phase": s.phase.name(),
        "pressure": (s.pressure * 100.0).round() / 100.0,
        "hostiles": s.ships.len(),
        "defenders": s.defs.len(),
        "self_cpu": s.snap.self_cpu,
        "self_rss": s.snap.self_rss,
        "wars": s.brain.wars,
    });
    let _ = fs::create_dir_all(cache_dir());
    let _ = fs::write(cache_dir().join("stats.json"), j.to_string());
}

// ------------------------------------------------------------------ headless screenshots

fn snap(o: Opts) -> Result<(), String> {
    let out = o.snap.clone().unwrap_or_default();
    let cfg = config::load();
    let fake = match &o.layout {
        Some(l) => Some(platform::Layout::parse(l)?),
        None => None,
    };
    let plat = open_platform(true, cfg.primary_only, fake)?;
    let g = geometry(&plat.layout);
    let mut gx = gfx::Gfx::new(plat.gl())?;
    gx.alloc(g.cols, g.rows, g.sc);
    let mut s = sim::Battle::new(o.seed.unwrap_or(3), brain::Brain::default());
    s.hulls = true;
    (s.speed, s.console_full) = (cfg.speed, cfg.console_full);
    let snaps: Vec<feed::Snapshot> = match &o.replay {
        Some(p) => fs::read_to_string(p)
            .map_err(|e| format!("{p}: {e}"))?
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
        None => {
            let mut sm = feed::Sampler::new();
            sm.privacy = cfg.privacy;
            sm.sample();
            std::thread::sleep(Duration::from_millis(1000));
            vec![sm.sample()]
        }
    };
    if snaps.is_empty() {
        return Err("no snapshots to replay".into());
    }
    let mut sc = Scene::new(&g, o.seed.unwrap_or(3));
    let raw = o.ptr;
    sc.orbit_t = o.t.unwrap_or(0.0);
    let focus = match o.focus.as_deref() {
        Some("star") => cam::Body::Star,
        Some("gate") => cam::Body::Gate,
        Some("moon") => cam::Body::Moon(0),
        _ => cam::Body::Planet,
    };
    let shot = match &o.shot {
        Some(n) => Some(
            cam::Shot::ALL
                .into_iter()
                .find(|s| s.name() == n.to_lowercase())
                .ok_or_else(|| {
                    let all: Vec<String> = cam::Shot::ALL.iter().map(|s| s.name()).collect();
                    format!("--shot one of: {}", all.join(" "))
                })?,
        ),
        None => None,
    };
    // place the camera (and give the sim its view) before anything moves
    let place = |sc: &mut Scene, s: &mut sim::Battle| {
        let moons = s.moons.len();
        sc.world = cam::World::at(sc.orbit_t, moons);
        if let Some((y, p, d)) = o.cam {
            sc.rig.pose(focus, y, p, d);
        } else if let Some(sh) = shot {
            sc.rig.play(sh, mood(s.phase));
        } else {
            sc.rig.direct(mood(s.phase), moons);
        }
        sc.rig.settle(&sc.world, 1.0);
        sc.cam = sc.rig.cam(g.c0, g.ph);
        s.set_view(sc.view(&g, s.life().scale));
    };
    place(&mut sc, &mut s);
    // fast-forward the war, feeding one snapshot per simulated second
    let mut fed = 0usize;
    let tick = |s: &mut sim::Battle, fed: &mut usize| {
        if s.ticks.is_multiple_of(30) {
            s.feed(snaps[(*fed).min(snaps.len() - 1)].clone());
            *fed += 1;
        }
        s.tick();
    };
    let limit = 30 * 3600;
    if let Some(u) = &o.until {
        let (name, extra) = u.split_once('+').unwrap_or((u.as_str(), "0"));
        if let Ok(secs) = name.parse::<f32>() {
            for _ in 0..(secs * 30.0) as usize {
                tick(&mut s, &mut fed);
            }
        } else {
            let mut n = 0;
            while s.phase.name() != name && n < limit {
                tick(&mut s, &mut fed);
                n += 1;
            }
            for _ in 0..(extra.parse::<f32>().unwrap_or(0.0) * 30.0) as usize {
                tick(&mut s, &mut fed);
            }
        }
    } else {
        for _ in 0..30 * 12 {
            tick(&mut s, &mut fed);
        }
    }
    sc.clock = o.t.unwrap_or(s.t);
    // re-aim for the phase we ended in, then let the ships settle around their new homes
    place(&mut sc, &mut s);
    for _ in 0..90 {
        tick(&mut s, &mut fed);
    }
    let mut overlay = vec![0u8; (g.cols * g.rows * 4) as usize];
    // let the panels find their corners and fade in (three seconds of placing, no sim)
    for _ in 0..90 {
        sc.place(1.0 / 30.0, &g, &s, &cfg, raw);
    }
    for _ in 0..6 {
        let steer = Steer {
            user: None,
            mood: mood(s.phase),
            pace: 1.0,
            procs: s.snap.nprocs,
        };
        sc.step(1.0 / 30.0, raw, &g, &steer, s.moons.len());
        sc.place(1.0 / 30.0, &g, &s, &cfg, raw);
        s.console_full = sc.console_pinned;
        s.set_view(sc.view(&g, s.life().scale));
        s.set_hover(raw);
        s.deco = sc.deco(&s, &g, &cfg);
        s.tick();
        s.stamp(&mut overlay, cfg.hud);
        sc.caption(&s, false);
        let f = sc.frame(&s, &g, &cfg, true, true);
        gx.render(&f, &overlay, plat.size.0, plat.size.1);
    }
    let (w, h) = plat.size;
    let px = gx.read(w, h);
    let file = fs::File::create(&out).map_err(|e| format!("{out}: {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&px))
        .map_err(|e| e.to_string())?;
    println!(
        "wrote {out} {w}x{h}  phase={}  hostiles={}  defenders={}  kills={}",
        s.phase.name(),
        s.ships.len(),
        s.defs.len(),
        s.war.kills.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Geo, Scene, geometry, hue_shift, mood};
    use crate::{brain::Brain, cam, config, panels, platform::Layout, sim};

    /// Monitor setups people really have, plus awkward ones.
    const LAYOUTS: [&str; 9] = [
        "1920x1080",
        "1366x768",
        "2560x1440",
        "3840x2160",
        "1080x1920",
        "3440x1440",
        "1920x1080,1920x1080",
        "1920x1080,2560x1440+1920+120*",
        "1920x1080,1920x1080,1920x1080",
    ];

    fn scene(l: &str, shot: cam::Shot) -> (Geo, Scene, sim::Battle) {
        let g = geometry(&Layout::parse(l).unwrap());
        let mut sc = Scene::new(&g, 5);
        let mut s = sim::Battle::new(5, Brain::default());
        s.hulls = true;
        sc.world = cam::World::at(sc.orbit_t, 2);
        sc.rig.play(shot, mood(s.phase));
        sc.rig.settle(&sc.world, 1.0);
        sc.cam = sc.rig.cam(g.c0, g.ph);
        s.set_view(sc.view(&g, 1.0));
        (g, sc, s)
    }

    /// Every layout: the overview frames every world inside the primary monitor, at any
    /// moment of the orbits, and the panels end up inside the monitors and apart.
    #[test]
    fn every_layout_frames_every_world_and_keeps_panels_apart() {
        let cfg = config::parse("console = full");
        for l in LAYOUTS {
            let (g, mut sc, mut s) = scene(l, cam::Shot::Overview);
            let f = g.works[g.primary];
            let m = 0.02 * f.2.min(f.3);
            for k in 0..24 {
                sc.orbit_t = k as f32 * 70.0;
                sc.world = cam::World::at(sc.orbit_t, 2);
                sc.rig.settle(&sc.world, 1.0);
                sc.cam = sc.rig.cam(g.c0, g.ph);
                for b in sc.world.bodies() {
                    let (x, y, z) = sc
                        .cam
                        .project(sc.world.pos(b))
                        .expect("in front of the camera");
                    let r = sc.cam.px(cam::World::radius(b), z);
                    assert!(
                        x - r >= f.0 + m
                            && x + r <= f.0 + f.2 - m
                            && y - r >= f.1 + m
                            && y + r <= f.1 + f.3 - m,
                        "{l}: {b:?} at {x:.0},{y:.0} r{r:.0} leaves the frame {f:?} (t={})",
                        sc.orbit_t
                    );
                }
            }
            // panels: place for a few simulated seconds
            s.set_view(sc.view(&g, 1.0));
            for _ in 0..300 {
                sc.place(1.0 / 30.0, &g, &s, &cfg, None);
            }
            let rects: Vec<panels::R> = sc
                .placed
                .iter()
                .map(|p| p.0)
                .filter(|r| r.2 > 0.0)
                .collect();
            assert!(!rects.is_empty(), "{l}: no panels");
            for (i, r) in rects.iter().enumerate() {
                assert!(
                    g.works.iter().any(|w| r.0 >= w.0
                        && r.1 >= w.1
                        && r.0 + r.2 <= w.0 + w.2
                        && r.1 + r.3 <= w.1 + w.3),
                    "{l}: panel {i} {r:?} is not inside a monitor"
                );
                for q in &rects[i + 1..] {
                    let hit =
                        r.0 < q.0 + q.2 && q.0 < r.0 + r.2 && r.1 < q.1 + q.3 && q.1 < r.1 + r.3;
                    assert!(!hit, "{l}: panels overlap {r:?} {q:?}");
                }
            }
        }
    }

    /// Every director shot keeps its subject on the primary monitor, on every layout.
    #[test]
    fn every_shot_keeps_its_subject_on_screen() {
        for l in LAYOUTS {
            for shot in cam::Shot::ALL {
                let (g, sc, _) = scene(l, shot);
                let f = g.works[g.primary];
                let b = match shot {
                    cam::Shot::StarClose => cam::Body::Star,
                    cam::Shot::GateWatch => cam::Body::Gate,
                    cam::Shot::MoonFly => cam::Body::Moon(0),
                    cam::Shot::Overview | cam::Shot::PullBack => cam::Body::System,
                    _ => cam::Body::Planet,
                };
                let (x, y, _) = sc.cam.project(sc.world.pos(b)).expect("subject in front");
                assert!(
                    x > f.0 && x < f.0 + f.2 && y > f.1 && y < f.1 + f.3,
                    "{l} {shot:?}: subject {b:?} at {x:.0},{y:.0} is off the primary monitor {f:?}"
                );
            }
        }
    }

    /// A 1080p screen whose bar and dock leave 977 px (the real desktop this was built on)
    /// still gets the full status that `console = full` asks for.
    #[test]
    fn real_work_area_keeps_the_full_status() {
        let cfg = config::parse("console = full");
        let (mut g, mut sc, s) = scene("1920x1080,1920x1080", cam::Shot::Overview);
        g.works[0] = (0.0, 32.0, 1920.0, 977.0);
        sc.place(1.0 / 30.0, &g, &s, &cfg, None);
        assert!(sc.console_pinned);
    }

    /// A small screen shows the short console even when the full one is configured.
    #[test]
    fn small_screens_use_the_short_console() {
        let cfg = config::parse("console = full");
        for (l, pinned) in [
            ("1920x1080", true),
            ("1366x768", false),
            ("1080x1920", true),
        ] {
            let (g, mut sc, s) = scene(l, cam::Shot::Overview);
            sc.place(1.0 / 30.0, &g, &s, &cfg, None);
            assert_eq!(sc.console_pinned, pinned, "{l}");
        }
    }

    #[test]
    fn hue_shift_is_a_rotation() {
        let c = [0.2, 0.7, 0.4];
        let same = hue_shift(c, 0.0);
        let full = hue_shift(c, std::f32::consts::TAU);
        for i in 0..3 {
            assert!((same[i] - c[i]).abs() < 1e-5 && (full[i] - c[i]).abs() < 1e-5);
        }
        let half = hue_shift(c, 2.0);
        assert!(
            ((half[0] + half[1] + half[2]) - 1.3).abs() < 1e-4,
            "brightness kept"
        );
        assert!((half[0] - c[0]).abs() > 0.05, "hue moved");
    }
}
