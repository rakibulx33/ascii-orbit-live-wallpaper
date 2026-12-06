//! ascii-orbit: a live ASCII wallpaper where your computer is a planet at war.
//!
//! Planet core = CPU, rings = RAM/swap, moons = disks, atmosphere = network.
//! Enemy ships are real resource-hungry, zombie, stuck or network-suspicious
//! processes; the bigger their hunger, the bigger the ship. Defenders are the
//! OS's own resource management. Visual only: nothing is ever killed.

mod brain;
mod broker;
mod config;
mod draw;
mod feed;
mod gfx;
mod input;
mod platform;
mod sim;

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const HELP: &str = "\
ascii-orbit: your computer as a planet at war (live ASCII wallpaper)

usage:
  ascii-orbit                  run as wallpaper (single instance)
  ascii-orbit on | off | toggle
  ascii-orbit status           running?, fps, own CPU and RAM, environment hints
  ascii-orbit settings         open the settings window
  ascii-orbit reload           re-read ~/.config/ascii-orbit/config
  ascii-orbit privacy off|ips|full
  ascii-orbit autostart on|off start with your session (no root)
  ascii-orbit dump             print one live system snapshot as JSON
  ascii-orbit uninstall [--yes]

dev / screenshots:
  --snap out.png [--replay f.jsonl] [--until war+30|calm|120] [--seed N] [--ptr X,Y] [--t S]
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
    c0: (f32, f32),
    r: f32,
    sc: i32,
    cols: i32,
    rows: i32,
    hud: (f32, f32, f32, f32),
    txt_org: (i32, i32),
}

fn geometry(l: &platform::Layout) -> Geo {
    let p = l.works[l.primary];
    let pm = l.mons[l.primary];
    let sc = if pm.h >= 2000 { 2 } else { 1 };
    let (cw, ch) = (gfx::CELL.0 * sc, gfx::CELL.1 * sc);
    // HUD + caption live on the right-most monitor
    let ri = (0..l.works.len())
        .max_by_key(|&i| l.works[i].x)
        .unwrap_or(0);
    let rw = l.works[ri];
    let hud_w = 40.0 * cw as f32;
    let hud = (
        rw.x as f32 + rw.w as f32 - hud_w - 20.0,
        rw.y as f32 + 24.0,
        hud_w,
        rw.h as f32 - 48.0,
    );
    // planet: primary work area, clear of the desktop-icon column (left) and the HUD (right)
    let left = p.w as f32 * 0.07;
    let right = if ri == l.primary { hud_w + 30.0 } else { 0.0 };
    let c0 = (
        p.x as f32 + left + (p.w as f32 - left - right) * 0.5,
        p.y as f32 + p.h as f32 * 0.5,
    );
    let w = l.canvas.w as f32;
    let h = l.canvas.h as f32;
    Geo {
        w,
        h,
        c0,
        r: 0.215 * pm.h as f32,
        sc,
        cols: l.canvas.w / cw,
        rows: l.canvas.h / ch,
        hud,
        txt_org: ((rw.x + 60) / cw, (rw.y + rw.h - 6 * ch - 10) / ch),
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

struct Scene {
    clock: f32,
    ptr: (f32, f32),
    ptr_amt: f32,
    trail: VecDeque<[f32; 3]>,
    last_trail: f32,
    pulse: [f32; 3],
    light: [f32; 3],
    roll: f32,
    /// planet spin rate (rad/s), eased toward what the pointer asks for
    spin: f32,
    /// planet rotation angle about its own axis, and the ring particles' clock
    spin_ang: f32,
    ring_t: f32,
    /// config `speed` and `spin` multipliers
    speed_mul: f32,
    spin_mul: f32,
    nz: f32,
    txt: [i32; 200],
    /// camera zoom: wheel-set level x hover dwell, eased
    zoom: f32,
    zoom_user: f32,
    /// 0 healthy .. 1 critical, eased; tints the planet
    stress: f32,
}

impl Scene {
    fn new(c0: (f32, f32)) -> Scene {
        Scene {
            clock: 0.0,
            ptr: (c0.0 + 500.0, c0.1 - 120.0),
            ptr_amt: 0.0,
            trail: VecDeque::new(),
            last_trail: 0.0,
            pulse: [0.0, 0.0, -1.0],
            light: [0.45, 0.30, 0.78],
            roll: 14.0,
            spin: 0.04,
            spin_ang: 0.0,
            ring_t: 0.0,
            speed_mul: 1.0,
            spin_mul: 1.0,
            nz: 0.30,
            txt: [0; 200],
            zoom: 1.0,
            zoom_user: 1.0,
            stress: 0.0,
        }
    }

    /// Smooth the pointer, update the trail, camera parallax and light. Returns (planet centre, ring normal).
    fn step(&mut self, dt: f32, raw: Option<(f32, f32)>, g: &Geo) -> ((f32, f32), [f32; 3]) {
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
        let dx = ((self.ptr.0 - g.c0.0) / 1920.0).clamp(-1.5, 1.5);
        let dy = ((self.ptr.1 - g.c0.1) / 1080.0).clamp(-1.0, 1.0);
        let a = 1.0 - (-dt * 4.5).exp();
        // steady camera (never upside down), a little parallax from the pointer
        self.roll += (14.0 + 6.0 * dx - self.roll) * a;
        self.nz += (0.30 - 0.06 * dy - self.nz) * a;
        // the planet turns on its own axis and the ring particles orbit with it.
        // The pointer steers it: right of the planet spins it right, left spins it
        // left, faster the further out. It keeps turning at the last setting.
        let want = (0.04 + 0.12 * dx.clamp(-1.0, 1.0)) * self.spin_mul;
        self.spin += (want - self.spin) * (1.0 - (-dt * 0.6).exp());
        self.spin_ang = (self.spin_ang + self.spin * dt).rem_euclid(std::f32::consts::TAU);
        self.ring_t += dt * self.spin * 10.0; // ring particles: 0.4x the old pace at the default spin
        let vx = ((self.ptr.0 - g.c0.0) / (g.r * 2.6)).clamp(-1.15, 1.15);
        let vy = (-(self.ptr.1 - g.c0.1) / (g.r * 2.2)).clamp(-0.8, 0.8);
        let n = (vx * vx + vy * vy + 0.78 * 0.78).sqrt();
        let b = 1.0 - (-dt * 3.0).exp();
        for (i, w) in [vx / n, vy / n, 0.78 / n].into_iter().enumerate() {
            self.light[i] += (w - self.light[i]) * b;
        }
        let c = (g.c0.0 - 14.0 * dx, g.c0.1 - 8.0 * dy);
        let ang = self.nz.acos();
        let roll = self.roll.to_radians();
        (
            c,
            [-ang.sin() * roll.sin(), ang.sin() * roll.cos(), self.nz],
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &self,
        s: &sim::Battle,
        c: (f32, f32),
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
        // colours drift slowly around the hue wheel (full cycle every 4 minutes)
        let hue = cfg
            .drift
            .map_or(0.0, |p| self.clock * std::f32::consts::TAU / p);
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
            c,
            r: g.r,
            life: s.life(),
            atmo: (s.atmo + s.atmo_hit).min(1.0),
            light: self.light,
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
            txt_org: g.txt_org,
            seed_org: (
                (c.0 as i32) / (gfx::CELL.0 * g.sc) - 3,
                (c.1 as i32) / (gfx::CELL.1 * g.sc),
            ),
            gain: cfg.intensity * 1.5,
            bloom: cfg.bloom,
            bloom2,
            upload,
        }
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

fn view_for(g: &Geo, c: (f32, f32), n: [f32; 3], scale: f32, spin: f32) -> sim::View {
    let cell = ((gfx::CELL.0 * g.sc) as f32, (gfx::CELL.1 * g.sc) as f32);
    let mut v = sim::View::new(g.w, g.h, c, g.r, n, scale, cell);
    v.cols = g.cols as usize;
    v.rows = g.rows as usize;
    v.hud = g.hud;
    v.spin = spin;
    v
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
    let mut plat = open_platform(false, cfg.primary_only)?;
    let mut g = geometry(&plat.layout);
    let mut gx = gfx::Gfx::new(plat.gl())?;
    gx.alloc(g.cols, g.rows, g.sc);
    let mut overlay = vec![0u8; (g.cols * g.rows * 4) as usize];
    let brain = brain::Brain::load(Some(state_dir().join("brain.json")));
    let mut s = sim::Battle::new(o.seed.unwrap_or_else(|| std::process::id() as u64), brain);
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
    let mut sc = Scene::new(g.c0);

    let start = Instant::now();
    let mut last_frame = start;
    let mut next_frame = start;
    let mut last_motion = start - Duration::from_secs(99);
    let mut last_raw: Option<(i32, i32)> = None;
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
        let mut fds: Vec<libc::pollfd> = Vec::with_capacity(8);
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
            }
            // wheel zoom only while the pointer is over bare desktop (never steal app scrolls)
            if wheel != 0 && broker.live && broker.desk {
                sc.zoom_user = (sc.zoom_user * 1.1f32.powi(wheel)).clamp(cfg.zoom.0, cfg.zoom.1);
            }
            if pressed
                && cfg.clicks
                && broker.live
                && broker.desk
                && let Some(p) = last_raw
            {
                let c = plat.layout.canvas;
                sc.pulse = [(p.0 - c.x) as f32, (p.1 - c.y) as f32, sc.clock];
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
        if !first && gap > period * 2 && gap < Duration::from_secs(5) {
            hitches += 1;
        }
        max_gap = max_gap.max(gap.min(Duration::from_secs(5)));
        // ---- frame
        let dt = now.duration_since(last_frame).as_secs_f32().min(0.1);
        last_frame = now;
        if broker.live {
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
        // hover zoom: rest the pointer on the planet and the camera glides in
        let still = now.duration_since(last_motion) > Duration::from_millis(1200);
        let on_planet =
            raw.is_some_and(|p| (p.0 - s.view.c.0).hypot(p.1 - s.view.c.1) < s.view.r * 1.2);
        let dwell = if still && on_planet && (!broker.live || broker.desk) {
            1.3
        } else {
            1.0
        };
        let za = 1.0 - (-dt * 2.5).exp();
        sc.zoom += (sc.zoom_user * dwell - sc.zoom) * za;
        sc.stress += (sim::smooth(0.2, 0.9, s.pressure) - sc.stress) * (1.0 - (-dt * 1.2).exp());
        let g = Geo {
            r: g.r * sc.zoom,
            ..g.clone()
        };
        (s.speed, s.console_full) = (cfg.speed, cfg.console_full);
        (sc.speed_mul, sc.spin_mul) = (cfg.speed, cfg.spin);
        let (c, n) = sc.step(dt, raw, &g);
        s.set_view(view_for(&g, c, n, s.life().scale, sc.spin_ang));
        s.set_hover(if hover_ok { raw } else { None });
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
        let f = sc.frame(&s, c, &g, &cfg, upload, !broker.on_battery);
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
fn open_platform(headless: bool, primary_only: bool) -> Result<platform::Platform, String> {
    match platform::Platform::open(headless, primary_only) {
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
    ms: [f32; 3],
    hitch: (u32, Duration, Duration),
) {
    let j = serde_json::json!({
        "ms_sample_per_s": ms[0],
        "ms_sim_per_frame": ms[1],
        "ms_gl_per_frame": ms[2],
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
    let plat = open_platform(true, cfg.primary_only)?;
    let g = geometry(&plat.layout);
    let mut gx = gfx::Gfx::new(plat.gl())?;
    gx.alloc(g.cols, g.rows, g.sc);
    let mut s = sim::Battle::new(o.seed.unwrap_or(3), brain::Brain::default());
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
    let mut sc = Scene::new(g.c0);
    let raw = o.ptr;
    let (c, n) = sc.step(0.0, raw, &g);
    s.set_view(view_for(&g, c, n, 1.0, sc.spin_ang));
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
    let mut overlay = vec![0u8; (g.cols * g.rows * 4) as usize];
    for i in 0..6 {
        let (c, n) = sc.step(1.0 / 30.0, raw, &g);
        s.set_view(view_for(&g, c, n, s.life().scale, sc.spin_ang));
        s.set_hover(raw);
        s.tick();
        s.stamp(&mut overlay, cfg.hud);
        sc.caption(&s, false);
        let f = sc.frame(&s, c, &g, &cfg, true, true);
        gx.render(&f, &overlay, plat.size.0, plat.size.1);
        let _ = i;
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
    use super::hue_shift;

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
