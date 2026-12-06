//! The war: planet = this machine, enemy ships = hostile processes, defenders
//! = the OS's own resource management. Everything is driven by `Snapshot`s.
//!
//! Kill rule = live truth: defender fire only strips a ship's cosmetic shield.
//! A ship dies when its real process exits or calms down. If a hog keeps
//! hogging, the war can be lost.
//!
//! Deterministic: no wall clock, no OS reads in here. Same snapshot sequence
//! fed at the same ticks + same seed = same state (tested).

use crate::brain::{Brain, WarRec};
use crate::feed::{Hostile, Kind, Snapshot, tier};
use std::collections::{HashMap, VecDeque};
use std::f32::consts::{PI, TAU};

/// A ship's identity: (pid, process start time) survives pid reuse.
pub type Key = (u32, u64);
/// position, velocity, facing of a fleet leader
type Pose = (f32, f32, f32, f32, f32);
/// where a bolt ended: x, y, who it hit, palette, flight direction
type Hit = (f32, f32, Option<Key>, u8, (f32, f32));

pub const TICK: f32 = 1.0 / 30.0;
pub const SECTORS: usize = 8;
const MAX_SHOTS: usize = 160;
const MAX_SPARKS: usize = 240;
const MAX_ROCKETS: usize = 6;
/// Seconds a new hostile drifts in as a small dim planet before it launches ships.
pub const SCOUT: f32 = 3.0;
/// Bolt speed (px/s at the reference 232 px planet radius).
pub const SHOT_SPEED: f32 = 380.0;

/// Top cruise speed by threat class (px/s at the reference planet radius).
pub fn vmax(k: Kind) -> f32 {
    match k {
        Kind::Intruder => 95.0,
        Kind::Hog => 58.0,
        Kind::Miner => 52.0,
        Kind::Leech => 45.0,
        Kind::Phantom => 42.0,
        Kind::Zombie => 22.0,
    }
}

/// Max engine acceleration: bigger ships are heavier and turn slower.
pub fn amax(tier: usize) -> f32 {
    130.0 / (1.0 + 0.5 * tier as f32)
}

/// Arrive steering with inertia. Desired velocity = the goal's own velocity
/// plus a pull toward it that slows on approach (fast cruise when far away).
/// The engine can only change velocity by `amax * dt` per step.
/// Returns (new velocity, fraction of max thrust used).
#[allow(clippy::too_many_arguments)]
pub fn steer(
    p: (f32, f32),
    v: (f32, f32),
    goal: (f32, f32),
    goal_v: (f32, f32),
    vmax: f32,
    amax: f32,
    rate: f32,
    dt: f32,
) -> ((f32, f32), f32) {
    let (dx, dy) = (goal.0 - p.0, goal.1 - p.1);
    let d = (dx * dx + dy * dy).sqrt();
    let speed = (d * rate).min(vmax * (1.0 + d / 500.0));
    let (ux, uy) = if d > 1e-3 {
        (dx / d, dy / d)
    } else {
        (0.0, 0.0)
    };
    let (sx, sy) = (goal_v.0 + ux * speed - v.0, goal_v.1 + uy * speed - v.1);
    let m = (sx * sx + sy * sy).sqrt();
    let lim = amax * dt;
    let f = if m > lim { lim / m } else { 1.0 };
    ((v.0 + sx * f, v.1 + sy * f), (m / lim.max(1e-6)).min(1.0))
}

/// Where to aim a bolt fired from `p` at `speed` to meet a target at `tp` moving at `tv`.
/// Returns (aim point, flight time).
pub fn lead(p: (f32, f32), tp: (f32, f32), tv: (f32, f32), speed: f32) -> ((f32, f32), f32) {
    let mut t = ((tp.0 - p.0).powi(2) + (tp.1 - p.1).powi(2)).sqrt() / speed;
    for _ in 0..3 {
        let a = (tp.0 + tv.0 * t, tp.1 + tv.1 * t);
        t = ((a.0 - p.0).powi(2) + (a.1 - p.1).powi(2)).sqrt() / speed;
    }
    ((tp.0 + tv.0 * t, tp.1 + tv.1 * t), t)
}

// overlay palette slots (renderer maps them to colours)
pub const P_DEF: u8 = 1;
pub const P_DEF_HI: u8 = 2;
pub const P_HOG: u8 = 3;
pub const P_HOG_HI: u8 = 4;
pub const P_SHOT_D: u8 = 5;
pub const P_FIRE: u8 = 7;
pub const P_LEECH: u8 = 8;
pub const P_MINER: u8 = 9;
pub const P_INTRUDER: u8 = 10;
pub const P_ZOMBIE: u8 = 11;
pub const P_PHANTOM: u8 = 12;
pub const P_HUD: u8 = 13;
pub const P_HUD_DIM: u8 = 14;
pub const P_WARN: u8 = 15;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Assemble,
    Calm,
    War,
    Victory,
    Defeat,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Assemble => "boot",
            Phase::Calm => "calm",
            Phase::War => "war",
            Phase::Victory => "victory",
            Phase::Defeat => "defeat",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DefKind {
    Scheduler,
    Reclaimer,
    Reaper,
    SwapBarge,
    Elevator,
    Firewall,
}

impl DefKind {
    pub fn name(self) -> &'static str {
        match self {
            DefKind::Scheduler => "scheduler",
            DefKind::Reclaimer => "reclaimer",
            DefKind::Reaper => "reaper",
            DefKind::SwapBarge => "swap-barge",
            DefKind::Elevator => "io-elevator",
            DefKind::Firewall => "firewall",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            DefKind::Scheduler => "sched",
            DefKind::Reclaimer => "reclaim",
            DefKind::Reaper => "reaper",
            DefKind::SwapBarge => "swap",
            DefKind::Elevator => "io",
            DefKind::Firewall => "fw",
        }
    }
    pub fn about(self) -> &'static str {
        match self {
            DefKind::Scheduler => "CPU scheduler: idle cores fight hogs",
            DefKind::Reclaimer => "page reclaim: free+cache RAM vs leeches",
            DefKind::Reaper => "init reaper: hunts zombies & phantoms",
            DefKind::SwapBarge => "swap: soaks memory overflow",
            DefKind::Elevator => "I/O scheduler: guards a disk",
            DefKind::Firewall => "net guard: blocks intruders",
        }
    }
    fn hunts(self, k: Kind) -> bool {
        matches!(
            (self, k),
            (DefKind::Scheduler, Kind::Hog)
                | (DefKind::Reclaimer, Kind::Leech)
                | (DefKind::SwapBarge, Kind::Leech)
                | (DefKind::Elevator, Kind::Miner)
                | (DefKind::Reaper, Kind::Zombie | Kind::Phantom)
                | (DefKind::Firewall, Kind::Intruder)
        )
    }
    fn credited_for(k: Kind) -> DefKind {
        match k {
            Kind::Hog => DefKind::Scheduler,
            Kind::Leech => DefKind::Reclaimer,
            Kind::Miner => DefKind::Elevator,
            Kind::Zombie | Kind::Phantom => DefKind::Reaper,
            Kind::Intruder => DefKind::Firewall,
        }
    }
}

/// Defense tactics the commander AI chooses between.
pub const OPTS: [&str; 5] = ["fortify", "reclaim", "firewall", "probe", "sortie"];

pub struct Ship {
    pub h: Hostile,
    pub x: f32,
    pub y: f32,
    /// real velocity (px/s); the sim integrates it, nothing teleports
    pub vx: f32,
    pub vy: f32,
    /// position at the previous tick, for render interpolation
    pub px: f32,
    pub py: f32,
    /// facing (+1 right, -1 left) with hysteresis so sprites don't flip-flop
    pub face: f32,
    /// engine burn 0..1 (steering accel / max accel) for the thrust flicker
    pub thrust: f32,
    pub ang: f32,
    pub shield: f32,
    /// >0 = still a drifting planet in deep space, being measured; not yet a ship.
    pub scout: f32,
    /// warp-in flash timer after the scout phase ends
    pub warp: f32,
    pub scanned: bool,
    pub wanted: u32,
    pub dying: f32,
    pub exited: bool,
    pub stagger: f32,
    pub leader: Option<(u32, u64)>,
    pub slot: usize,
}

impl Ship {
    pub fn key(&self) -> (u32, u64) {
        (self.h.pid, self.h.start)
    }
    pub fn tier(&self) -> usize {
        if matches!(self.h.kind, Kind::Zombie) {
            0
        } else {
            tier(self.h.power)
        }
    }
    pub fn live(&self) -> bool {
        self.scout <= 0.0 && self.dying <= 0.0
    }
}

pub struct Defender {
    pub kind: DefKind,
    pub ang: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vy: f32,
    pub px: f32,
    pub py: f32,
    pub cool: f32,
    pub rise: f32,
    pub moon: usize,
}

/// A bolt: constant speed, leads its target and homes in.
pub struct Shot {
    pub x: f32,
    pub y: f32,
    pub px: f32,
    pub py: f32,
    pub vx: f32,
    pub vy: f32,
    pub target: Option<(u32, u64)>,
    pub ttl: f32,
    pub pal: u8,
}

pub struct Spark {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub ttl: f32,
    pub pal: u8,
    pub glyph: u8,
}

pub struct Rocket {
    pub x: f32,
    pub y: f32,
    pub px: f32,
    pub py: f32,
    pub vx: f32,
    pub vy: f32,
    pub target: Option<(u32, u64)>,
    pub goal: (f32, f32),
    pub ttl: f32,
    pub orbiting: f32,
    pub trail: [(f32, f32); 4],
    pub cool: f32,
}

pub struct Moon {
    pub path: String,
    pub total: u64,
    pub used: u64,
    pub io: f32,
    /// crack level 0..1 from a miner eating this disk's I/O
    pub dmg: f32,
    pub ang: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Default, Clone)]
pub struct Kill {
    pub name: String,
    pub pid: u32,
    pub cpu: f32,
    pub rss: u64,
    pub by: Option<DefKind>,
}

#[derive(Default)]
pub struct WarStats {
    pub n: u32,
    pub t0: f32,
    pub kills: Vec<Kill>,
    pub peak: f32,
    pub opt_time: HashMap<&'static str, f32>,
    pub report: Vec<String>,
}

/// A world's name tag: leader line from the limb, a headline and a detail line.
#[derive(Clone, Debug, Default)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    /// the world's radius on screen (px): the leader starts at its limb
    pub r: f32,
    pub head: String,
    pub sub: String,
    pub pal: u8,
}

/// Camera-side decorations the main loop hands to the overlay each frame.
#[derive(Clone, Debug, Default)]
pub struct Deco {
    pub labels: Vec<Label>,
    /// shot title card (text, 0..1 visibility), drawn low on the primary screen
    pub title: Option<(String, f32)>,
    pub title_at: (f32, f32),
    /// top-down minimap: (x, z in -1..1, glyph, palette), and the camera (x, z, heading)
    pub orrery: Vec<(f32, f32, u8, u8)>,
    pub orrery_cam: Option<(f32, f32, f32)>,
    /// map rings (orbits, belt edges) as radii in map units, and the caption (mode . shot)
    pub orrery_rings: Vec<(f32, u8)>,
    pub orrery_caption: String,
    /// focused world on the map (bracketed)
    pub orrery_focus: Option<(f32, f32)>,
}

/// Screen geometry the sim needs (all px, canvas-relative).
#[derive(Clone, Debug)]
pub struct View {
    pub w: f32,
    pub h: f32,
    pub c: (f32, f32),
    pub r: f32,
    pub n: [f32; 3],
    pub e1: [f32; 3],
    pub e2: [f32; 3],
    pub scale: f32,
    pub cw: f32,
    pub ch: f32,
    pub cols: usize,
    pub rows: usize,
    pub hud: (f32, f32, f32, f32),
    /// planet's rotation about its own axis (rad); the core wedges turn with the surface
    pub spin: f32,
    /// the other worlds on screen: (x, y, radius px); radius 0 = behind the camera
    pub star: (f32, f32, f32),
    pub gate: (f32, f32, f32),
    /// disk moons: (x, y, depth toward the viewer relative to the planet centre in px, radius px)
    pub moon_at: Vec<(f32, f32, f32, f32)>,
    /// top-left corner of the system map (px)
    pub map: (f32, f32),
    /// placed panels (map, console, war report): x, y, w, h px and opacity
    pub panels: [(f32, f32, f32, f32); 3],
    pub panel_alpha: [f32; 3],
    /// monitor rectangles (canvas px): labels and panels stay inside one
    pub mons: Vec<(f32, f32, f32, f32)>,
}

impl View {
    pub fn new(
        w: f32,
        h: f32,
        c: (f32, f32),
        r: f32,
        n: [f32; 3],
        scale: f32,
        cell: (f32, f32),
    ) -> View {
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
        let n = [n[0] / l, n[1] / l, n[2] / l];
        let mut e1 = [n[1], -n[0], 0.0];
        let l1 = (e1[0] * e1[0] + e1[1] * e1[1]).sqrt().max(1e-6);
        e1 = [e1[0] / l1, e1[1] / l1, 0.0];
        let e2 = [
            n[1] * e1[2] - n[2] * e1[1],
            n[2] * e1[0] - n[0] * e1[2],
            n[0] * e1[1] - n[1] * e1[0],
        ];
        View {
            w,
            h,
            c,
            r,
            n,
            e1,
            e2,
            scale,
            cw: cell.0,
            ch: cell.1,
            cols: (w / cell.0) as usize,
            rows: (h / cell.1) as usize,
            hud: (w - 360.0, 40.0, 340.0, h - 120.0),
            spin: 0.0,
            star: (0.0, 0.0, 0.0),
            gate: (0.0, 0.0, 0.0),
            moon_at: Vec::new(),
            map: (24.0, 24.0),
            panels: [(0.0, 0.0, 0.0, 0.0); 3],
            panel_alpha: [1.0; 3],
            mons: Vec::new(),
        }
    }
    /// Where core sector `k` sits on the star's limb (screen px). The shader, hover and
    /// hog fire all use this one mapping: sector k is centred at angle (k + 0.5) / 8 turn - pi.
    pub fn core_pt(&self, k: usize) -> Option<(f32, f32)> {
        let a = (k as f32 + 0.5) / SECTORS as f32 * TAU - PI;
        (self.star.2 > 0.0).then(|| {
            (
                self.star.0 + a.cos() * self.star.2,
                self.star.1 + a.sin() * self.star.2,
            )
        })
    }
    pub fn on_screen(&self, b: (f32, f32, f32)) -> bool {
        b.2 > 0.0 && b.0 > 0.0 && b.0 < self.w && b.1 > 0.0 && b.1 < self.h
    }
    /// The world a kind of ship lives around: hogs circle the star (CPU), intruders
    /// guard the gate (network), the rest the planet. Falls back to the planet
    /// when that world is off screen. Returns (centre, lane scale px).
    pub fn home(&self, k: Kind) -> ((f32, f32), f32) {
        let clamp = |r: f32| r.clamp(26.0, self.h * 0.16);
        match k {
            Kind::Hog if self.on_screen(self.star) => {
                ((self.star.0, self.star.1), clamp(self.star.2 * 0.62))
            }
            Kind::Intruder if self.on_screen(self.gate) => {
                ((self.gate.0, self.gate.1), clamp(self.gate.2 * 0.42))
            }
            _ => (self.c, clamp(self.r)),
        }
    }
    /// Where new hostiles come from: out of the wormhole gate, or deep space.
    pub fn gate_mouth(&self) -> Option<(f32, f32)> {
        self.on_screen(self.gate)
            .then_some((self.gate.0, self.gate.1))
    }
    /// Point on the ring plane at radius r (px) and angle th: (screen x, screen y, depth z toward viewer).
    pub fn plane_pt(&self, r: f32, th: f32) -> (f32, f32, f32) {
        let r = r * self.scale;
        let (c, s) = (th.cos() * r, th.sin() * r);
        let p = [
            c * self.e1[0] + s * self.e2[0],
            c * self.e1[1] + s * self.e2[1],
            c * self.e1[2] + s * self.e2[2],
        ];
        (self.c.0 + p[0], self.c.1 - p[1], p[2])
    }
    pub fn occluded(&self, x: f32, y: f32, z: f32) -> bool {
        let (dx, dy) = (x - self.c.0, self.c.1 - y);
        let d2 = dx * dx + dy * dy;
        d2 < self.r * self.r && z < (self.r * self.r - d2).sqrt()
    }
    /// Screen-space ellipse around the planet where ships hold position.
    pub fn space_pt(&self, rad: f32, ang: f32) -> (f32, f32) {
        self.space_at(self.c, rad, ang)
    }
    pub fn space_at(&self, c: (f32, f32), rad: f32, ang: f32) -> (f32, f32) {
        (c.0 + ang.cos() * rad, c.1 + ang.sin() * rad * 0.46)
    }
    pub fn edge_pt(&self, ang: f32) -> (f32, f32) {
        let (dx, dy) = (ang.cos(), ang.sin());
        let mut t = f32::MAX;
        for (v, lo, hi, o) in [
            (dx, -40.0, self.w + 40.0, self.c.0),
            (dy, -40.0, self.h + 40.0, self.c.1),
        ] {
            if v.abs() > 1e-6 {
                t = t.min(((lo - o) / v).max((hi - o) / v));
            }
        }
        (self.c.0 + dx * t, self.c.1 + dy * t)
    }
}

/// xorshift64*: tiny, deterministic, good enough for visuals.
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn f(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}

pub fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Each threat class holds its own zone around the planet:
/// (screen angle centre, half spread, distance factor). Angle 0 = right, +pi/2 = down.
pub fn lane(k: Kind) -> (f32, f32, f32) {
    match k {
        Kind::Hog => (-0.55, 0.6, 1.0),  // upper right, aimed at the core
        Kind::Leech => (PI, 0.7, 1.0),   // left, draining the rings
        Kind::Miner => (0.9, 0.35, 1.0), // beside the busiest disk moon
        Kind::Zombie => (PI * 0.5, 1.0, 1.3), // the graveyard below
        Kind::Phantom => (-PI * 0.5, 0.5, 0.95),
        Kind::Intruder => (0.1, 0.35, 1.7), // deep space, far right
    }
}

fn name_hash(s: &str) -> u32 {
    s.bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

pub struct Battle {
    pub rng: Rng,
    pub brain: Brain,
    pub view: View,
    pub t: f32,
    pub tp: f32,
    acc: f32,
    pub ticks: u64,
    pub phase: Phase,
    pub snap: Snapshot,
    pub has_snap: bool,
    pub ships: Vec<Ship>,
    pub defs: Vec<Defender>,
    pub shots: Vec<Shot>,
    pub sparks: Vec<Spark>,
    pub rockets: Vec<Rocket>,
    pub moons: Vec<Moon>,
    pub heat: [f32; SECTORS],
    /// scorch per core wedge from hogs running there (0..~0.7)
    pub scorch: [f32; SECTORS],
    /// up to 3 bites in the memory ring, flat [angle, half width, depth] each
    pub bite: [f32; 9],
    /// atmosphere flicker while an intruder hits the network layer
    pub atmo_hit: f32,
    pub ring: [f32; 3],
    pub atmo: f32,
    pub pressure: f32,
    pub integrity: f32,
    hi_for: f32,
    lo_for: f32,
    load_for: f32,
    oom_seen: u64,
    pub opt: &'static str,
    pub thought: String,
    pub log: VecDeque<String>,
    pub war: WarStats,
    pub news: String,
    probe_at: f32,
    pub hover: Option<Target>,
    pub net_hist: VecDeque<f32>,
    pub hover_at: (f32, f32),
    /// pointer (canvas px) while it is live over the desktop
    pub ptr: Option<(f32, f32)>,
    /// always show the full telemetry panel (config `console = full`)
    pub console_full: bool,
    /// animation pace multiplier (config `speed`)
    pub speed: f32,
    pub cause: &'static str,
    /// labels, title card, minimap: set by the camera each frame
    pub deco: Deco,
    /// ships and defenders are drawn as 3D hulls by the scene, not as ASCII sprites
    pub hulls: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Ship(usize),
    Def(usize),
    Moon(usize),
    Core(usize),
    Ring,
}

impl Battle {
    pub fn new(seed: u64, brain: Brain) -> Battle {
        Battle {
            rng: Rng::new(seed),
            brain,
            view: View::new(
                1920.0,
                1080.0,
                (960.0, 540.0),
                232.0,
                [-0.24, 0.92, 0.30],
                1.0,
                (10.0, 18.0),
            ),
            t: 0.0,
            tp: 0.0,
            acc: 0.0,
            ticks: 0,
            phase: Phase::Assemble,
            snap: Snapshot::default(),
            has_snap: false,
            ships: Vec::new(),
            defs: Vec::new(),
            shots: Vec::new(),
            sparks: Vec::new(),
            rockets: Vec::new(),
            moons: Vec::new(),
            heat: [0.0; SECTORS],
            scorch: [0.0; SECTORS],
            bite: [0.0; 9],
            atmo_hit: 0.0,
            ring: [0.0, 0.0, -1.0],
            atmo: 0.0,
            pressure: 0.0,
            integrity: 1.0,
            hi_for: 0.0,
            lo_for: 0.0,
            load_for: 0.0,
            oom_seen: u64::MAX,
            opt: "fortify",
            thought: "booting kernel".into(),
            log: VecDeque::new(),
            war: WarStats::default(),
            news: String::new(),
            probe_at: 20.0,
            hover: None,
            net_hist: VecDeque::new(),
            hover_at: (0.0, 0.0),
            ptr: None,
            console_full: false,
            speed: 1.0,
            cause: "cpu",
            deco: Deco::default(),
            hulls: false,
        }
    }

    pub fn set_view(&mut self, v: View) {
        self.view = v;
    }

    fn say(&mut self, msg: String) {
        let t = if self.phase == Phase::War {
            self.t - self.war.t0
        } else {
            self.t
        };
        let (m, s) = ((t / 60.0) as u32, (t % 60.0) as u32);
        self.log.push_back(format!("+{m:02}:{s:02} {msg}"));
        while self.log.len() > 7 {
            self.log.pop_front();
        }
    }

    // ------------------------------------------------------------ data in

    /// New live sample: reconcile ships with the real hostile processes.
    pub fn feed(&mut self, s: Snapshot) {
        let first = !self.has_snap;
        self.has_snap = true;
        // ---- pressure: how hard is the machine struggling (0..1)
        let mem_p = smooth(0.70, 0.97, s.mem_frac());
        let swap_p = smooth(100.0, 2000.0, s.swap_io);
        // io pressure can sit high for hours on some disks: only spikes above the 5-min baseline count
        let io_p = (s.psi_io - s.psi_io_base).max(0.0) / 40.0 + s.psi_io / 400.0;
        let psi_p = (s.psi_cpu / 60.0).max(s.psi_mem / 25.0).max(io_p);
        let load_p = s.load1 / s.ncores.max(1) as f32 / 2.0;
        let parts = [
            ("cpu", s.cpu * 0.9),
            ("ram", mem_p),
            ("swap", swap_p),
            ("stall", psi_p),
            ("load", load_p * 0.8),
        ];
        let (cause, p) = parts
            .into_iter()
            .fold(("cpu", 0.0f32), |a, b| if b.1 > a.1 { b } else { a });
        let p = p.clamp(0.0, 1.0);
        self.cause = cause;
        self.pressure = if first {
            p
        } else {
            self.pressure + (p - self.pressure) * 0.5
        };
        self.integrity = 1.0 - self.pressure;
        // ---- planet uniforms
        let n = s.cores.len();
        if !s.cores.is_empty() {
            for k in 0..SECTORS {
                let (mut sum, mut cnt) = (0.0, 0);
                for (i, c) in s.cores.iter().enumerate() {
                    if i * SECTORS / n == k {
                        sum += c;
                        cnt += 1;
                    }
                }
                self.heat[k] = if cnt > 0 {
                    sum / cnt as f32
                } else {
                    s.cores[k * n / SECTORS]
                };
            }
        }
        let tot = s.mem_total.max(1) as f32;
        self.ring = [
            s.mem_used as f32 / tot,
            s.mem_cache as f32 / tot,
            if s.swap_total > 0 {
                s.swap_used as f32 / s.swap_total as f32
            } else {
                -1.0
            },
        ];
        self.atmo = ((1.0 + (s.net_rx + s.net_tx) / 1024.0).log10() / 5.0).clamp(0.0, 1.0);
        self.net_hist.push_back(self.atmo);
        if self.net_hist.len() > 24 {
            self.net_hist.pop_front();
        }
        // ---- disks become moons
        if self.moons.len() != s.mounts.len()
            || self
                .moons
                .iter()
                .zip(&s.mounts)
                .any(|(m, n)| m.path != n.path)
        {
            let k = s.mounts.len().max(1) as f32;
            self.moons = s
                .mounts
                .iter()
                .enumerate()
                .map(|(i, m)| Moon {
                    path: m.path.clone(),
                    total: m.total,
                    used: m.used,
                    io: m.io,
                    dmg: 0.0,
                    ang: i as f32 / k * TAU + 0.6,
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                })
                .collect();
        }
        for (m, n) in self.moons.iter_mut().zip(&s.mounts) {
            (m.total, m.used, m.io) = (n.total, n.used, n.io);
        }
        // ---- war triggers that need the snapshot diff
        if self.oom_seen != u64::MAX && s.oom_kills > self.oom_seen && self.phase == Phase::War {
            self.say("OOM killer fired: a process was sacrificed".into());
            self.oom_seen = s.oom_kills;
            self.snap = s;
            self.enter(Phase::Defeat);
            return;
        }
        self.oom_seen = s.oom_kills;
        self.reconcile(&s);
        self.snap = s;
        self.defenders();
    }

    fn reconcile(&mut self, s: &Snapshot) {
        let mut idx: HashMap<(u32, u64), usize> = HashMap::with_capacity(self.ships.len());
        for (i, sh) in self.ships.iter().enumerate() {
            if sh.dying <= 0.0 {
                idx.insert(sh.key(), i);
            }
        }
        let mut present = vec![false; self.ships.len()];
        let mut stagger = 0.0;
        for h in &s.hostiles {
            let key = (h.pid, h.start);
            if let Some(&i) = idx.get(&key) {
                present[i] = true;
                let sh = &mut self.ships[i];
                let old_tier = sh.tier();
                sh.h = h.clone();
                if sh.tier() > old_tier && sh.live() {
                    let msg = format!(
                        "{}[{}] -> {}",
                        trim(&h.name, 14),
                        h.pid,
                        crate::feed::TIER_NAMES[sh.tier()]
                    );
                    self.say(msg);
                }
                continue;
            }
            // new hostile: arrives from deep space
            // enter from deep space on the side of its own lane, so it never crosses the planet
            let (center, spread, _) = lane(h.kind);
            let ang = center + self.rng.range(-spread, spread);
            let arriving = self.has_snap && self.ticks > 0;
            let (mut x, mut y) = self.view.edge_pt(ang);
            if arriving && let Some(g) = self.view.gate_mouth() {
                // everything comes in through the wormhole gate
                (x, y) = (
                    g.0 + self.rng.range(-20.0, 20.0),
                    g.1 + self.rng.range(-12.0, 12.0),
                );
            } else if arriving {
                // appears as a small planet just inside the visible edge of deep space
                let v = &self.view;
                x = (x + (v.c.0 - x) * 0.18).clamp(50.0, (v.w - 60.0).max(120.0));
                y = (y + (v.c.1 - y) * 0.18).clamp(40.0, v.h - 60.0);
            }
            let wanted = self.brain.wanted(&h.name);
            let o = self.brain.offender(&h.name);
            o.seen += 1;
            o.peak_cpu = o.peak_cpu.max(h.cpu);
            o.peak_rss = o.peak_rss.max(h.rss);
            self.ships.push(Ship {
                h: h.clone(),
                x,
                y,
                vx: 0.0,
                vy: 0.0,
                px: x,
                py: y,
                face: if x < self.view.c.0 { 1.0 } else { -1.0 },
                thrust: 0.0,
                ang,
                shield: 1.0,
                scout: if arriving { SCOUT + stagger } else { 0.0 },
                warp: 0.0,
                scanned: !matches!(h.kind, Kind::Intruder | Kind::Phantom),
                wanted,
                dying: 0.0,
                exited: false,
                stagger: 0.0,
                leader: None,
                slot: 0,
            });
            present.push(true);
            stagger += 0.35;
            if self.phase != Phase::Assemble {
                let tag = if wanted >= 2 {
                    format!(" WANTED x{wanted}")
                } else {
                    String::new()
                };
                self.say(format!(
                    "+ {} {}[{}]{tag}",
                    h.kind.label().to_lowercase(),
                    trim(&h.name, 14),
                    h.pid
                ));
                if matches!(h.kind, Kind::Zombie | Kind::Phantom | Kind::Intruder) {
                    let key = (h.pid, h.start);
                    self.launch(Some(key));
                }
            }
        }
        // gone from the hostile list: the process exited or calmed down = kill
        for (i, alive) in present.iter().enumerate() {
            if *alive || i >= self.ships.len() {
                continue;
            }
            let sh = &mut self.ships[i];
            if sh.dying > 0.0 {
                continue;
            }
            if sh.scout > 0.0 {
                sh.dying = TICK * 1.5; // never became a ship: fades away quietly
                continue;
            }
            sh.dying = 1.4;
            sh.exited = sh.h.pid == 0 || !s.alive(sh.h.pid);
            let by = DefKind::credited_for(sh.h.kind);
            let k = Kill {
                name: sh.h.name.clone(),
                pid: sh.h.pid,
                cpu: sh.h.cpu,
                rss: sh.h.rss,
                by: Some(by),
            };
            let (x, y, t, v) = (sh.x, sh.y, sh.tier(), (sh.vx, sh.vy));
            let verb = if sh.exited { "destroyed" } else { "repelled" };
            let name = trim(&k.name, 14);
            let msg = if sh.h.kind == Kind::Zombie {
                format!("x {name}[{}] reaped", k.pid)
            } else {
                format!("x {name}[{}] {verb}:{}", k.pid, by.short())
            };
            self.burst_v(x, y, 10 + 6 * t, P_FIRE, v);
            self.say(msg);
            self.brain.offender(&k.name).kills += 1;
            if self.phase == Phase::War {
                self.war.kills.push(k);
            }
        }
        // fleets: same-name processes fly in formation behind the hungriest one
        let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, sh) in self.ships.iter().enumerate() {
            if sh.dying <= 0.0 && sh.h.kind != Kind::Zombie {
                groups.entry(name_hash(&sh.h.name)).or_default().push(i);
            }
        }
        for sh in self.ships.iter_mut() {
            sh.leader = None;
        }
        for (_, mut g) in groups {
            if g.len() < 3 {
                continue;
            }
            g.sort_by(|&a, &b| {
                self.ships[b]
                    .h
                    .power
                    .total_cmp(&self.ships[a].h.power)
                    .then(a.cmp(&b))
            });
            let lead = self.ships[g[0]].key();
            for (slot, &i) in g.iter().enumerate().skip(1) {
                self.ships[i].leader = Some(lead);
                self.ships[i].slot = slot;
            }
        }
    }

    /// Defender roster follows real headroom.
    fn defenders(&mut self) {
        let s = &self.snap;
        let want_of = |k: DefKind| -> usize {
            match k {
                DefKind::Scheduler => ((1.0 - s.cpu) * 8.0).round().clamp(1.0, 8.0) as usize,
                DefKind::Reclaimer => ((1.0 - s.mem_frac()) * 6.0).round().clamp(1.0, 6.0) as usize,
                DefKind::Reaper => 1 + (s.zombies > 3) as usize,
                DefKind::SwapBarge => (s.swap_total > 0) as usize,
                DefKind::Elevator => s
                    .mounts
                    .iter()
                    .filter(|m| m.io > 1024.0 * 1024.0)
                    .count()
                    .min(3),
                DefKind::Firewall => 0, // drawn as a shield arc, not a ship
            }
        };
        let kinds = [
            DefKind::Scheduler,
            DefKind::Reclaimer,
            DefKind::Reaper,
            DefKind::SwapBarge,
            DefKind::Elevator,
        ];
        let wants = kinds.map(want_of);
        for (k, need) in kinds.into_iter().zip(wants) {
            let have = self.defs.iter().filter(|d| d.kind == k).count();
            for i in have..need {
                let ang = i as f32 / need.max(1) as f32 * TAU + self.rng.range(0.0, 0.4);
                let moon = if k == DefKind::Elevator {
                    let mut busy: Vec<usize> = (0..self.moons.len()).collect();
                    busy.sort_by(|&a, &b| self.moons[b].io.total_cmp(&self.moons[a].io));
                    busy.get(i).copied().unwrap_or(0)
                } else {
                    0
                };
                let (x, y) = self.view.c;
                self.defs.push(Defender {
                    kind: k,
                    ang,
                    x,
                    y,
                    z: 0.0,
                    vx: 0.0,
                    vy: 0.0,
                    px: x,
                    py: y,
                    cool: self.rng.range(0.5, 2.0),
                    rise: 1.0,
                    moon,
                });
            }
            if have > need {
                let mut drop = have - need;
                let mut i = self.defs.len();
                while drop > 0 && i > 0 {
                    i -= 1;
                    if self.defs[i].kind == k {
                        let d = self.defs.remove(i);
                        self.burst(d.x, d.y, 4, P_DEF);
                        drop -= 1;
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ lifecycle

    pub fn life(&self) -> Life {
        let tp = self.tp;
        let mut d = Life {
            // the planet only glitches when the machine is really struggling
            corrupt: smooth(0.5, 1.0, 1.0 - self.integrity) * 0.55,
            ..Life::default()
        };
        match self.phase {
            Phase::Assemble => {
                d.ring = smooth(0.8, 5.6, tp);
                d.scale = 1.0 + 0.42 * (1.0 - smooth(0.8, 7.5, tp));
                d.planet = smooth(4.2, 8.2, tp);
                d.seed = smooth(0.0, 0.9, tp) * (1.0 - smooth(3.2, 5.6, tp));
                d.corrupt = 0.0;
            }
            Phase::Defeat => {
                d.dissolve = smooth(0.0, 7.0, tp);
                d.fade = 1.0 - smooth(6.6, 9.8, tp);
            }
            Phase::Victory => d.flare = smooth(0.0, 1.2, tp) * (1.0 - smooth(6.0, 15.0, tp)),
            _ => {}
        }
        d
    }

    fn enter(&mut self, ph: Phase) {
        let was = self.phase;
        self.phase = ph;
        self.tp = 0.0;
        match ph {
            Phase::War => {
                self.brain.wars += 0; // counted when it ends
                self.war = WarStats {
                    n: self.brain.wars + 1,
                    t0: self.t,
                    ..WarStats::default()
                };
                let mut top: Vec<&Ship> = self.ships.iter().filter(|s| s.dying <= 0.0).collect();
                top.sort_by(|a, b| b.h.power.total_cmp(&a.h.power));
                let names: Vec<String> = top.iter().take(3).map(|s| s.h.name.clone()).collect();
                for n in &names {
                    self.brain.offender(n).wars += 1;
                }
                self.news = match names.first() {
                    Some(n) => format!("contact: {n} leads the attack"),
                    None => "contact: system under pressure".into(),
                };
                self.say(format!("WAR #{} declared", self.war.n));
            }
            Phase::Victory | Phase::Defeat if was == Phase::War => {
                self.end_war(ph == Phase::Victory)
            }
            Phase::Calm => self.news = "all quiet. patrols out".into(),
            _ => {}
        }
    }

    fn end_war(&mut self, won: bool) {
        let secs = self.t - self.war.t0;
        let freed_rss: u64 = self.war.kills.iter().map(|k| k.rss).sum();
        let freed_cpu: f32 = self.war.kills.iter().map(|k| k.cpu).sum();
        let total: f32 = self.war.opt_time.values().sum::<f32>().max(1e-3);
        let reward = if won { 1.0 } else { -0.6 };
        let shares: Vec<(&'static str, f32)> = self
            .war
            .opt_time
            .iter()
            .map(|(k, v)| (*k, v / total))
            .collect();
        for (o, share) in shares {
            self.brain.learn(o, reward, share);
        }
        let mut mvp: HashMap<DefKind, u32> = HashMap::new();
        for k in &self.war.kills {
            if let Some(b) = k.by {
                *mvp.entry(b).or_default() += 1;
            }
        }
        let mvp = mvp
            .into_iter()
            .max_by_key(|(k, n)| (*n, k.name()))
            .map(|(k, _)| k.name())
            .unwrap_or("none");
        self.brain.record_war(WarRec {
            n: self.war.n,
            won,
            secs,
            kills: self.war.kills.len() as u32,
            freed_rss,
            freed_cpu,
        });
        self.brain.save();
        // what-if: the hungriest processes still alive
        let mut alive: Vec<&Ship> = self
            .ships
            .iter()
            .filter(|s| s.dying <= 0.0 && s.h.pid != 0)
            .collect();
        alive.sort_by(|a, b| b.h.power.total_cmp(&a.h.power).then(a.h.pid.cmp(&b.h.pid)));
        let whatif: Vec<String> = alive
            .iter()
            .take(2)
            .map(|s| {
                let gain = if s.h.rss > (512 << 20) || s.h.cpu < 5.0 {
                    format!("+{} ram", bytes(s.h.rss))
                } else {
                    format!("+{:.0}% cpu", s.h.cpu)
                };
                format!("if kill {}[{}] {gain}", trim(&s.h.name, 14), s.h.pid)
            })
            .collect();
        let (m, s) = ((secs / 60.0) as u32, (secs % 60.0) as u32);
        let mut rep = vec![
            format!(
                "WAR #{} {m}m{s:02}s {}",
                self.war.n,
                if won { "VICTORY" } else { "DEFEAT" }
            ),
            format!("{} neutralized  mvp {mvp}", self.war.kills.len()),
            format!("freed {} ram {:.0}% cpu", bytes(freed_rss), freed_cpu),
        ];
        rep.extend(whatif);
        while rep.len() < 5 {
            rep.push(String::new());
        }
        self.war.report = rep;
        self.say(format!(
            "war #{} {}",
            self.war.n,
            if won { "won" } else { "lost" }
        ));
    }

    /// How far the renderer is between the previous tick and the current one (0..1).
    pub fn alpha(&self) -> f32 {
        (self.acc / TICK).clamp(0.0, 1.0)
    }

    pub fn step(&mut self, dt: f32) -> u32 {
        // after a stall the sim slows down rather than jumping several ticks at once
        self.acc = (self.acc + dt * self.speed).min(0.1);
        let mut n = 0;
        while self.acc >= TICK {
            self.acc -= TICK;
            self.tick();
            n += 1;
        }
        n
    }

    pub fn tick(&mut self) {
        self.t += TICK;
        self.tp += TICK;
        self.ticks += 1;
        for s in &mut self.ships {
            (s.px, s.py) = (s.x, s.y);
        }
        for d in &mut self.defs {
            (d.px, d.py) = (d.x, d.y);
        }
        for r in &mut self.rockets {
            (r.px, r.py) = (r.x, r.y);
        }
        for s in &mut self.shots {
            (s.px, s.py) = (s.x, s.y);
        }
        self.phases();
        if self.ticks.is_multiple_of(30) {
            self.plan();
        }
        self.move_all();
        self.damage();
        self.fire();
        self.shots_tick();
        self.rockets_tick();
        let drag = (-1.6 * TICK).exp();
        for s in &mut self.sparks {
            s.vx *= drag;
            s.vy *= drag;
            s.x += s.vx * TICK;
            s.y += s.vy * TICK;
            s.ttl -= TICK;
        }
        self.sparks.retain(|s| s.ttl > 0.0);
        self.ships.retain(|s| {
            s.dying <= 0.0 || {
                // keep while the death animation runs
                s.dying > TICK
            }
        });
        for s in &mut self.ships {
            if s.dying > 0.0 {
                s.dying -= TICK;
            }
        }
    }

    fn phases(&mut self) {
        let p = self.pressure;
        if p >= 0.5 {
            self.hi_for += TICK
        } else {
            self.hi_for = 0.0
        }
        if p < 0.35 {
            self.lo_for += TICK
        } else {
            self.lo_for = 0.0
        }
        let s = &self.snap;
        let overload = s.load1 >= 2.0 * s.ncores.max(1) as f32;
        if overload {
            self.load_for += TICK
        } else {
            self.load_for = (self.load_for - TICK).max(0.0)
        }
        let thrash = s.mem_frac() >= 0.95 && s.swap_io > 500.0;
        let big = self
            .ships
            .iter()
            .any(|s| s.live() && (s.tier() >= 4 || s.h.kind == Kind::Intruder));
        match self.phase {
            Phase::Assemble if self.tp > 8.5 => self.enter(Phase::Calm),
            Phase::Calm if self.has_snap && (self.hi_for >= 5.0 || big) => self.enter(Phase::War),
            Phase::War => {
                *self.war.opt_time.entry(self.opt).or_default() += TICK;
                self.war.peak = self.war.peak.max(p);
                if thrash || self.load_for >= 60.0 {
                    self.say(if thrash {
                        "memory exhausted, swap thrashing".into()
                    } else {
                        "cpu overrun 60 s".into()
                    });
                    self.enter(Phase::Defeat);
                } else if !big && self.lo_for >= 20.0 && !self.war.kills.is_empty() {
                    self.enter(Phase::Victory);
                } else if !big && self.lo_for >= 60.0 {
                    self.enter(Phase::Victory); // ceasefire: the pressure lifted on its own
                }
            }
            Phase::Victory if self.tp > 15.0 => self.enter(Phase::Calm),
            Phase::Defeat if self.tp > 10.0 => self.enter(Phase::Assemble),
            _ => {}
        }
    }

    /// Commander utility AI: pick the tactic the real pressure mix calls for.
    fn plan(&mut self) {
        let s = &self.snap;
        let count = |k: Kind| {
            self.ships
                .iter()
                .filter(|x| x.live() && x.h.kind == k)
                .count() as f32
        };
        let biggest = self
            .ships
            .iter()
            .filter(|x| x.live())
            .map(|x| x.h.power)
            .fold(0.0, f32::max);
        let scores = [
            s.cpu.max(s.psi_cpu / 60.0) + 0.1 * count(Kind::Hog),
            smooth(0.5, 0.95, s.mem_frac()) + 0.1 * count(Kind::Leech),
            0.35 * count(Kind::Intruder),
            0.12 * (count(Kind::Zombie) + count(Kind::Phantom)),
            biggest * 1.5,
        ];
        let mut best = (0usize, -1.0f32);
        for (i, sc) in scores.iter().enumerate() {
            let v = sc * self.brain.weight(OPTS[i]) + self.rng.f() * 0.03;
            if v > best.1 {
                best = (i, v);
            }
        }
        self.opt = OPTS[best.0];
        self.thought = match self.opt {
            "fortify" => format!("fortifying core (cpu {:.0}%)", s.cpu * 100.0),
            "reclaim" => format!("reclaiming rings (ram {:.0}%)", s.mem_frac() * 100.0),
            "firewall" => "firewall up: intruders".into(),
            "probe" => "probes out: hunting zombies".into(),
            _ => "sortie on the biggest ship".into(),
        };
        if self.opt == "probe" {
            let target = self
                .ships
                .iter()
                .find(|x| {
                    x.live()
                        && matches!(x.h.kind, Kind::Zombie | Kind::Phantom | Kind::Intruder)
                        && !x.scanned
                })
                .map(|x| x.key());
            if target.is_some() {
                self.launch(target);
            }
        }
        if self.phase == Phase::Calm && self.t > self.probe_at {
            self.probe_at = self.t + self.rng.range(25.0, 45.0);
            self.launch(None); // exploration probe
        }
    }

    /// The exact resource a ship feeds on, in screen px: a hog's CPU core wedge,
    /// the RAM ring, its disk moon, the network atmosphere. None = takes nothing.
    /// Ring-plane angle and screen point (at the memory ring) closest to a ship, skipping the hidden side.
    fn ring_toward(&self, s: &Ship) -> (f32, (f32, f32)) {
        let v = &self.view;
        (0..32)
            .map(|i| {
                let th = i as f32 / 32.0 * TAU;
                (th, v.plane_pt(v.r * 1.75, th))
            })
            .filter(|(_, p)| !v.occluded(p.0, p.1, p.2))
            .min_by(|a, b| {
                let da = (a.1.0 - s.x).powi(2) + (a.1.1 - s.y).powi(2);
                let db = (b.1.0 - s.x).powi(2) + (b.1.1 - s.y).powi(2);
                da.total_cmp(&db)
            })
            .map(|(th, p)| (th, (p.0, p.1)))
            .unwrap_or((0.0, v.c))
    }

    /// Logical damage from live numbers: each eater marks the resource it feeds on, and
    /// the mark fades when the process exits or calms. Cosmetic only, never touches the OS.
    fn damage(&mut self) {
        let ease = |cur: f32, goal: f32| {
            cur + (goal - cur) * (1.0 - (-TICK * if goal > cur { 2.0 } else { 0.7 }).exp())
        };
        let n = self.snap.cores.len().max(1);
        let tot = self.snap.mem_total.max(1) as f32;
        let busiest =
            (0..self.moons.len()).max_by(|&a, &b| self.moons[a].io.total_cmp(&self.moons[b].io));
        let mut sc = [0.0f32; SECTORS];
        let mut mo = vec![0.0f32; self.moons.len()];
        let mut bites: Vec<(f32, f32)> = Vec::new(); // (ring angle, share of RAM)
        let mut intruder = false;
        let mut hits: Vec<(f32, f32)> = Vec::new();
        for s in self.ships.iter().filter(|s| s.live() && s.scanned) {
            match s.h.kind {
                Kind::Hog => {
                    let k = (s.h.core as usize).min(n - 1) * SECTORS / n;
                    sc[k] = sc[k].max((s.h.cpu / 100.0).min(1.0) * 0.7);
                }
                Kind::Leech => bites.push((self.ring_toward(s).0, s.h.rss as f32 / tot)),
                Kind::Miner => {
                    if let Some(i) = busiest {
                        mo[i] = mo[i].max((s.h.io / (64.0 * 1048576.0)).min(1.0) * 0.8);
                    }
                }
                Kind::Intruder => intruder = true,
                _ => {}
            }
            // a hit lands on the resource every ~0.7 s, staggered per process
            if (self.ticks + s.h.pid as u64).is_multiple_of(21)
                && let Some(p) = self.drain_point(s)
            {
                hits.push(p);
            }
        }
        for (x, y) in hits {
            self.burst(x, y, 2, P_FIRE);
        }
        for (c, g) in self.scorch.iter_mut().zip(sc) {
            *c = ease(*c, g);
        }
        for (m, g) in self.moons.iter_mut().zip(mo) {
            m.dmg = ease(m.dmg, g);
        }
        bites.sort_by(|a, b| b.1.total_cmp(&a.1));
        for i in 0..3 {
            let b = &mut self.bite[i * 3..i * 3 + 3];
            let (goal_a, w, d) = match bites.get(i) {
                Some(&(a, share)) => (a, (0.10 + share).min(0.6), (0.2 + share * 2.0).min(0.7)),
                None => (b[0], b[1], 0.0),
            };
            if b[2] < 0.01 {
                b[0] = goal_a; // fresh bite: appear where the leech is
            } else {
                let da = (goal_a - b[0] + PI).rem_euclid(TAU) - PI;
                b[0] += da * 0.1;
            }
            b[1] = w;
            b[2] = ease(b[2], d);
        }
        self.atmo_hit = ease(
            self.atmo_hit,
            if intruder {
                0.25 * (0.6 + 0.4 * (self.t * 3.0).sin())
            } else {
                0.0
            },
        );
    }

    /// Every resource a ship really uses, as (screen point on that world, share 0..1,
    /// palette): CPU on the star, RAM on the ring, disk I/O on the busiest moon,
    /// network on the gate. Zero-use resources are left out.
    pub fn links(&self, s: &Ship) -> Vec<((f32, f32), f32, u8)> {
        let v = &self.view;
        let h = &s.h;
        let mut out = Vec::with_capacity(4);
        let cores = self.snap.ncores.max(1) as f32;
        // CPU comes from the sector of the core it runs on, even when the star is off
        // screen (the bolts fly in from that side)
        if h.cpu > 3.0
            && let Some(p) = v.core_pt(self.core_sector(h.core))
        {
            out.push((p, (h.cpu / 100.0 / cores * 4.0).clamp(0.1, 1.0), P_HOG_HI));
        }
        let mem = self.snap.mem_total.max(1) as f32;
        if h.rss as f32 > mem * 0.02 {
            out.push((
                self.ring_toward(s).1,
                (h.rss as f32 / mem * 12.0).clamp(0.1, 1.0),
                P_DEF_HI,
            ));
        }
        if h.io > 65536.0
            && let Some(m) = self.moons.iter().max_by(|a, b| a.io.total_cmp(&b.io))
        {
            out.push(((m.x, m.y), (h.io / 8e6).clamp(0.1, 1.0), P_MINER));
        }
        if (!h.remote.is_empty() || h.kind == Kind::Intruder) && v.on_screen(v.gate) {
            out.push(((v.gate.0, v.gate.1), 0.6, P_INTRUDER));
        }
        out
    }

    /// The star sector of a CPU core (the same grouping as the heat uniforms).
    pub fn core_sector(&self, core: u32) -> usize {
        let n = self.snap.cores.len().max(1);
        (core as usize).min(n - 1) * SECTORS / n
    }

    pub fn drain_point(&self, s: &Ship) -> Option<(f32, f32)> {
        let v = &self.view;
        match s.h.kind {
            Kind::Hog if v.star.2 > 0.0 => v.core_pt(self.core_sector(s.h.core)),
            Kind::Intruder if v.on_screen(v.gate) => Some((v.gate.0, v.gate.1)),
            Kind::Hog => {
                // the wedge of the core this process last ran on (same mapping as the shader)
                let n = self.snap.cores.len().max(1);
                let k = (s.h.core as usize).min(n - 1) * SECTORS / n;
                let th = (k as f32 + 0.5) / SECTORS as f32 * TAU - PI + v.spin;
                let (x, y, _) = v.plane_pt(v.r * 0.62, th);
                Some((x, y))
            }
            Kind::Leech => Some(self.ring_toward(s).1),
            Kind::Miner | Kind::Phantom => self
                .moons
                .iter()
                .max_by(|a, b| a.io.total_cmp(&b.io))
                .map(|m| (m.x, m.y)),
            Kind::Intruder => {
                let a = (s.y - v.c.1).atan2(s.x - v.c.0);
                Some((v.c.0 + a.cos() * v.r * 1.08, v.c.1 + a.sin() * v.r * 1.08))
            }
            Kind::Zombie => None,
        }
    }

    fn launch(&mut self, target: Option<(u32, u64)>) {
        if self.rockets.len() >= MAX_ROCKETS {
            return;
        }
        let ang = match target.and_then(|k| self.ships.iter().find(|s| s.key() == k)) {
            Some(s) => (s.y - self.view.c.1).atan2(s.x - self.view.c.0),
            None => self.rng.range(-PI, PI),
        };
        let (x, y) = (
            self.view.c.0 + ang.cos() * self.view.r,
            self.view.c.1 + ang.sin() * self.view.r,
        );
        let goal = self.view.space_pt(
            self.view.r * self.rng.range(3.6, 4.6),
            ang + self.rng.range(-0.4, 0.4),
        );
        self.rockets.push(Rocket {
            x,
            y,
            px: x,
            py: y,
            vx: ang.cos() * 60.0,
            vy: ang.sin() * 60.0,
            target,
            goal,
            ttl: if target.is_some() { 16.0 } else { 9.0 },
            orbiting: 0.0,
            trail: [(x, y); 4],
            cool: 0.5,
        });
    }

    // ------------------------------------------------------------ motion

    fn move_all(&mut self) {
        let v = self.view.clone();
        let t = self.t;
        // moons orbit slowly on the ring plane
        for (i, m) in self.moons.iter_mut().enumerate() {
            m.ang += TICK * 0.035;
            (m.x, m.y, m.z) = match v.moon_at.get(i) {
                Some(&(x, y, z, _)) => (x, y, z),
                None => v.plane_pt(v.r * 2.85, m.ang),
            };
        }
        // ships
        let leaders: HashMap<Key, Pose> = self
            .ships
            .iter()
            .filter(|s| s.dying <= 0.0)
            .map(|s| (s.key(), (s.x, s.y, s.vx, s.vy, s.face)))
            .collect();
        let sortie = self.opt == "sortie" && self.phase == Phase::War;
        let mut by_kind: HashMap<Kind, Vec<Key>> = HashMap::new();
        for s in self
            .ships
            .iter()
            .filter(|s| s.dying <= 0.0 && s.leader.is_none())
        {
            by_kind.entry(s.h.kind).or_default().push(s.key());
        }
        let mut lanes: HashMap<Key, (usize, usize)> = HashMap::new();
        for (_, mut keys) in by_kind {
            keys.sort();
            let n = keys.len();
            for (i, k) in keys.into_iter().enumerate() {
                lanes.insert(k, (i, n));
            }
        }
        let mut warps: Vec<(f32, f32)> = Vec::new();
        let sc = v.r / 232.0; // speeds are tuned for a 232 px planet
        let gm = 15.0 * (2.7 * v.r.clamp(26.0, v.h * 0.16)).powi(2); // ~15 px/s^2 at the lanes
        for s in &mut self.ships {
            s.warp = (s.warp - TICK).max(0.0);
            if s.dying > 0.0 {
                // wreck: coasts on its last velocity, slowly
                let drag = (-1.2 * TICK).exp();
                (s.vx, s.vy) = (s.vx * drag, s.vy * drag);
                s.x += s.vx * TICK;
                s.y += s.vy * TICK;
                continue;
            }
            let (slot, count) = lanes.get(&s.key()).copied().unwrap_or((0, 1));
            let (center, spread, far) = lane(s.h.kind);
            let u = if count > 1 {
                (slot as f32 + 0.5) / count as f32 * 2.0 - 1.0
            } else {
                0.0
            };
            s.ang = center + spread * u + 0.05 * (t * 0.2 + s.h.pid as f32).sin();
            let (hc, hr) = v.home(s.h.kind);
            let rad = hr * (2.7 + 0.22 * s.tier() as f32 + 0.4 * (slot % 2) as f32) * far;
            let mut goal_v = (0.0, 0.0);
            let mut goal = match s.h.kind {
                Kind::Miner => match self.moons.iter().max_by(|a, b| a.io.total_cmp(&b.io)) {
                    Some(m) => (
                        m.x + s.ang.cos() * 70.0,
                        m.y - 26.0 - 22.0 * (slot % 3) as f32,
                    ),
                    None => v.space_at(hc, rad, s.ang),
                },
                _ => v.space_at(hc, rad, s.ang),
            };
            if let Some(&(lx, ly, lvx, lvy, lf)) = s.leader.and_then(|k| leaders.get(&k)) {
                let row = (s.slot as f32 / 4.0).ceil();
                let col = ((s.slot - 1) % 4) as f32 - 1.5;
                goal = (lx - 34.0 * row * lf, ly + col * 22.0);
                goal_v = (lvx, lvy); // fly in formation: match the leader's velocity
            }
            // never under the HUD or off the canvas
            goal.0 = goal.0.clamp(60.0, (v.w - 60.0).max(120.0));
            goal.1 = goal.1.clamp(40.0, v.h - 60.0);
            let top = vmax(s.h.kind) * sc;
            if s.scout > 0.0 {
                // deep space: a slow drift toward the planet while it is measured
                s.scout -= TICK;
                let (dx, dy) = (hc.0 - s.x, hc.1 - s.y);
                let d = (dx * dx + dy * dy).sqrt().max(1.0);
                (s.vx, s.vy) = (dx / d * 8.0 * sc, dy / d * 8.0 * sc);
                s.x += s.vx * TICK;
                s.y += s.vy * TICK;
                if s.scout <= 0.0 {
                    // warp-in: drops out of warp with a burst of speed toward its lane
                    let (gx, gy) = (goal.0 - s.x, goal.1 - s.y);
                    let g = (gx * gx + gy * gy).sqrt().max(1.0);
                    (s.vx, s.vy) = (gx / g * top * 2.5, gy / g * top * 2.5);
                    s.warp = 1.2;
                    warps.push((s.x, s.y));
                }
                continue;
            }
            let rate = if s.h.kind == Kind::Intruder { 0.5 } else { 0.4 };
            let (nv, burn) = steer(
                (s.x, s.y),
                (s.vx, s.vy),
                goal,
                goal_v,
                top,
                amax(s.tier()) * sc,
                rate,
                TICK,
            );
            (s.vx, s.vy) = nv;
            s.thrust = burn;
            // gravity: the home world pulls; the engines hold station against it
            let (cx, cy) = (hc.0 - s.x, hc.1 - s.y);
            let r2 = (cx * cx + cy * cy).max(hr * hr);
            let r = r2.sqrt();
            let g = gm / r2;
            s.vx += cx / r * g * TICK;
            s.vy += cy / r * g * TICK;
            if s.h.kind == Kind::Phantom {
                // stuck I/O: the engine sputters
                s.vy += (t * 1.2 + s.h.pid as f32).sin() * 25.0 * TICK;
            }
            // a little space drag so boosts and knockbacks bleed off
            let drag = (-0.35 * TICK).exp();
            (s.vx, s.vy) = (s.vx * drag, s.vy * drag);
            let sp = (s.vx * s.vx + s.vy * s.vy).sqrt();
            if sp > top * 3.0 {
                (s.vx, s.vy) = (s.vx / sp * top * 3.0, s.vy / sp * top * 3.0);
            }
            s.x += s.vx * TICK;
            s.y += s.vy * TICK;
            if s.vx > 8.0 {
                s.face = 1.0;
            } else if s.vx < -8.0 {
                s.face = -1.0;
            }
            s.shield = (s.shield + TICK * (0.04 + s.h.power * 0.6)).min(1.0);
            if s.stagger > 0.0 {
                s.stagger -= TICK;
            }
        }
        for (x, y) in warps {
            self.burst(x, y, 10, P_DEF_HI);
        }
        // defenders orbit the planet on the ring plane
        let biggest = self
            .ships
            .iter()
            .filter(|s| s.live())
            .max_by(|a, b| a.h.power.total_cmp(&b.h.power))
            .map(|s| (s.x, s.y));
        for d in &mut self.defs {
            if d.rise > 0.0 {
                d.rise = (d.rise - TICK * 0.8).max(0.0);
            }
            let rad = match d.kind {
                DefKind::Scheduler => v.r * if self.opt == "fortify" { 2.2 } else { 2.55 },
                DefKind::Reclaimer => v.r * 1.85,
                DefKind::Reaper => v.r * 1.15,
                DefKind::SwapBarge => v.r * 2.7,
                _ => v.r * 2.85,
            };
            // Kepler: inner orbits run faster (same law as the ring particles in the shader)
            let w = if d.kind == DefKind::Elevator {
                0.0
            } else {
                0.4 * (rad / v.r).powf(-1.5)
            };
            d.ang += w * TICK;
            // CPU scheduler sentinels guard the star (CPU), when it is on screen
            let at_star = d.kind == DefKind::Scheduler && v.on_screen(v.star);
            let star_rad = v.star.2 * if self.opt == "fortify" { 1.35 } else { 1.6 };
            let star_pt = |a: f32| {
                (
                    v.star.0 + a.cos() * star_rad,
                    v.star.1 + a.sin() * star_rad * 0.46,
                )
            };
            let mut goal = if at_star {
                let p = star_pt(d.ang);
                (p.0, p.1, v.r)
            } else if d.kind == DefKind::Elevator {
                match self.moons.get(d.moon) {
                    Some(m) => (
                        m.x + (t * 0.8).cos() * 26.0,
                        m.y + (t * 0.8).sin() * 12.0,
                        m.z,
                    ),
                    None => (v.c.0, v.c.1, 0.0),
                }
            } else {
                v.plane_pt(rad * (1.0 - 0.7 * d.rise), d.ang)
            };
            // the orbit point's own velocity, so defenders ride the orbit instead of chasing it
            let ahead = v.plane_pt(rad * (1.0 - 0.7 * d.rise), d.ang + w * TICK);
            let mut goal_v = if at_star {
                let p = star_pt(d.ang + w * TICK);
                ((p.0 - goal.0) / TICK, (p.1 - goal.1) / TICK)
            } else if d.kind == DefKind::Elevator {
                (0.0, 0.0)
            } else {
                ((ahead.0 - goal.0) / TICK, (ahead.1 - goal.1) / TICK)
            };
            if sortie
                && d.kind == DefKind::Scheduler
                && let Some(b) = biggest
            {
                goal = (b.0 + d.ang.cos() * 110.0, b.1 + d.ang.sin() * 50.0, v.r);
                goal_v = (0.0, 0.0);
            }
            let sc = v.r / 232.0;
            let ((nvx, nvy), _) = steer(
                (d.x, d.y),
                (d.vx, d.vy),
                (goal.0, goal.1),
                goal_v,
                220.0 * sc,
                500.0 * sc,
                1.5,
                TICK,
            );
            (d.vx, d.vy) = (nvx, nvy);
            d.x += d.vx * TICK;
            d.y += d.vy * TICK;
            d.z = goal.2;
            d.cool -= TICK;
        }
    }

    fn fire(&mut self) {
        if !matches!(self.phase, Phase::Calm | Phase::War | Phase::Victory) {
            return;
        }
        let boost = |o: &str, k: DefKind| -> f32 {
            match (o, k) {
                ("fortify", DefKind::Scheduler) | ("sortie", DefKind::Scheduler) => 1.8,
                ("reclaim", DefKind::Reclaimer | DefKind::SwapBarge) => 1.8,
                ("probe", DefKind::Reaper) => 1.6,
                _ => 1.0,
            }
        };
        for i in 0..self.defs.len() {
            let d = &self.defs[i];
            if d.cool > 0.0 || d.rise > 0.3 || self.view.occluded(d.x, d.y, d.z) {
                continue;
            }
            let (dx, dy, kind) = (d.x, d.y, d.kind);
            let target = self
                .ships
                .iter()
                .filter(|s| s.live() && kind.hunts(s.h.kind))
                .min_by(|a, b| {
                    let da = (a.x - dx).powi(2) + (a.y - dy).powi(2);
                    let db = (b.x - dx).powi(2) + (b.y - dy).powi(2);
                    da.total_cmp(&db)
                })
                .map(|s| (s.key(), (s.x, s.y), (s.vx, s.vy)));
            let b = boost(self.opt, kind);
            self.defs[i].cool = self.rng.range(2.0, 3.8) / b;
            if let Some((key, tp, tv)) = target {
                self.shot((dx, dy), tp, tv, Some(key), P_SHOT_D);
            }
        }
    }

    /// Fire a bolt from `p` that leads a target at `tp` moving at `tv`.
    fn shot(
        &mut self,
        p: (f32, f32),
        tp: (f32, f32),
        tv: (f32, f32),
        target: Option<(u32, u64)>,
        pal: u8,
    ) {
        if self.shots.len() >= MAX_SHOTS {
            return;
        }
        let speed = SHOT_SPEED * self.view.r / 232.0;
        let (aim, t) = lead(p, tp, tv, speed);
        let (dx, dy) = (aim.0 - p.0, aim.1 - p.1);
        let d = (dx * dx + dy * dy).sqrt().max(1e-3);
        self.shots.push(Shot {
            x: p.0,
            y: p.1,
            px: p.0,
            py: p.1,
            vx: dx / d * speed,
            vy: dy / d * speed,
            target,
            ttl: (t * 1.6 + 0.3).min(4.0),
            pal,
        });
    }

    fn shots_tick(&mut self) {
        let mut hits: Vec<Hit> = Vec::new();
        let hit_r = 0.9 * self.view.cw.max(self.view.ch);
        for s in &mut self.shots {
            let speed = (s.vx * s.vx + s.vy * s.vy).sqrt();
            let tgt = s
                .target
                .and_then(|k| self.ships.iter().find(|x| x.key() == k && x.dying <= 0.0));
            if let Some(p) = tgt {
                // homing: re-lead the moving target, turn at most ~4 rad/s
                let (aim, _) = lead((s.x, s.y), (p.x, p.y), (p.vx, p.vy), speed);
                let want = (aim.1 - s.y).atan2(aim.0 - s.x);
                let cur = s.vy.atan2(s.vx);
                let turn = ((want - cur + PI).rem_euclid(TAU) - PI).clamp(-2.5 * TICK, 2.5 * TICK);
                let a = cur + turn;
                (s.vx, s.vy) = (a.cos() * speed, a.sin() * speed);
            }
            s.x += s.vx * TICK;
            s.y += s.vy * TICK;
            s.ttl -= TICK;
            let close =
                tgt.is_some_and(|p| (p.x - s.x).powi(2) + (p.y - s.y).powi(2) < hit_r * hit_r);
            if close || s.ttl <= 0.0 {
                let target = if close { s.target } else { None };
                hits.push((
                    s.x,
                    s.y,
                    target,
                    s.pal,
                    (s.vx / speed.max(1e-3), s.vy / speed.max(1e-3)),
                ));
                s.ttl = 0.0;
            }
        }
        self.shots.retain(|s| s.ttl > 0.0);
        for (x, y, target, pal, dir) in hits {
            if let Some(k) = target
                && let Some(sh) = self
                    .ships
                    .iter_mut()
                    .find(|s| s.key() == k && s.dying <= 0.0)
            {
                sh.shield -= 0.14 / (1.0 + sh.tier() as f32);
                if sh.shield <= 0.0 {
                    sh.shield = 0.35; // staggered, but the real process is still running
                    sh.stagger = 0.6;
                }
                // momentum: the bolt pushes the ship, heavy ships barely move
                // a nudge per bolt: sustained fire must never beat the engines (amax)
                let kick = 18.0 / (1.0 + sh.tier() as f32);
                sh.vx += dir.0 * kick;
                sh.vy += dir.1 * kick;
            }
            self.burst_v(
                x,
                y,
                3,
                if pal == P_SHOT_D { P_DEF_HI } else { P_FIRE },
                (dir.0 * 60.0, dir.1 * 60.0),
            );
        }
    }

    fn rockets_tick(&mut self) {
        let mut done = Vec::new();
        let mut scanned = Vec::new();
        let mut shots = Vec::new();
        for (i, r) in self.rockets.iter_mut().enumerate() {
            r.ttl -= TICK;
            let tp = r
                .target
                .and_then(|k| self.ships.iter().find(|s| s.key() == k && s.dying <= 0.0))
                .map(|s| ((s.x, s.y), (s.vx, s.vy)));
            let tv = tp.map(|t| t.1).unwrap_or((0.0, 0.0));
            let tp = tp.map(|t| t.0);
            let goal = match (r.target, tp) {
                (Some(_), Some(p)) if r.orbiting > 0.0 => {
                    let a = r.orbiting * 2.4;
                    (p.0 + a.cos() * 46.0, p.1 + a.sin() * 22.0)
                }
                (Some(_), Some(p)) => p,
                (Some(_), None) => {
                    r.ttl = r.ttl.min(0.6);
                    (r.x, r.y)
                }
                (None, _) => r.goal,
            };
            let (dx, dy) = (goal.0 - r.x, goal.1 - r.y);
            let d = (dx * dx + dy * dy).sqrt().max(1e-3);
            let speed = if r.orbiting > 0.0 { 90.0 } else { 300.0 };
            r.vx += (dx / d * speed - r.vx) * (TICK * 3.0).min(1.0);
            r.vy += (dy / d * speed - r.vy) * (TICK * 3.0).min(1.0);
            r.x += r.vx * TICK;
            r.y += r.vy * TICK;
            if self.ticks.is_multiple_of(3) {
                r.trail.rotate_right(1);
                r.trail[0] = (r.x, r.y);
            }
            if let (Some(key), Some(p)) = (r.target, tp) {
                if r.orbiting <= 0.0 && d < 40.0 {
                    r.orbiting = TICK;
                    scanned.push(key);
                } else if r.orbiting > 0.0 {
                    r.orbiting += TICK;
                    r.cool -= TICK;
                    if r.cool <= 0.0 {
                        r.cool = 1.1;
                        shots.push(((r.x, r.y), p, tv, r.target));
                    }
                }
            } else if r.target.is_none() && d < 30.0 {
                r.goal = self.view.c; // exploration done: come home
                if ((r.x - self.view.c.0).powi(2) + (r.y - self.view.c.1).powi(2)).sqrt()
                    < self.view.r
                {
                    r.ttl = 0.0;
                }
            }
            if r.ttl <= 0.0 {
                done.push(i);
            }
        }
        for k in scanned {
            if let Some(s) = self.ships.iter_mut().find(|s| s.key() == k)
                && !s.scanned
            {
                s.scanned = true;
                let msg = if s.h.remote.is_empty() {
                    format!("probe tagged {}[{}]", trim(&s.h.name, 14), s.h.pid)
                } else {
                    format!("probe traced {}", s.h.remote)
                };
                let (x, y) = (s.x, s.y);
                self.burst(x, y, 6, P_DEF_HI);
                self.say(msg);
            }
        }
        for (p, tp, tv, k) in shots {
            self.shot(p, tp, tv, k, P_SHOT_D);
        }
        for i in done.into_iter().rev() {
            let r = self.rockets.remove(i);
            self.burst(r.x, r.y, 5, P_FIRE);
        }
    }

    fn burst(&mut self, x: f32, y: f32, n: usize, pal: u8) {
        self.burst_v(x, y, n, pal, (0.0, 0.0));
    }

    /// Sparks flung from (x, y), carrying the source's momentum `base`.
    fn burst_v(&mut self, x: f32, y: f32, n: usize, pal: u8, base: (f32, f32)) {
        const G: &[u8] = b"*+x.'";
        for _ in 0..n {
            let a = self.rng.range(0.0, TAU);
            let v = self.rng.range(25.0, 90.0);
            let glyph = G[(self.rng.f() * 5.0) as usize % 5];
            self.sparks.push(Spark {
                x,
                y,
                vx: base.0 + a.cos() * v,
                vy: base.1 + a.sin() * v * 0.6,
                ttl: self.rng.range(0.6, 1.4),
                pal,
                glyph,
            });
        }
        let n = self.sparks.len();
        if n > MAX_SPARKS {
            self.sparks.drain(..n - MAX_SPARKS);
        }
    }

    // ------------------------------------------------------------ hover

    /// What is under the pointer (canvas px)?
    pub fn pick(&self, px: f32, py: f32) -> Option<Target> {
        let v = &self.view;
        let mut best: Option<(f32, Target)> = None;
        let mut consider = |d2: f32, r: f32, t: Target| {
            if d2 < r * r && best.is_none_or(|(b, _)| d2 < b) {
                best = Some((d2, t));
            }
        };
        for (i, s) in self.ships.iter().enumerate() {
            if s.live() {
                let r = 14.0 + 10.0 * s.tier() as f32;
                consider(
                    (s.x - px).powi(2) + ((s.y - py) * 1.6).powi(2),
                    r,
                    Target::Ship(i),
                );
            }
        }
        for (i, d) in self.defs.iter().enumerate() {
            if !v.occluded(d.x, d.y, d.z) {
                consider(
                    (d.x - px).powi(2) + ((d.y - py) * 1.6).powi(2),
                    16.0,
                    Target::Def(i),
                );
            }
        }
        for (i, m) in self.moons.iter().enumerate() {
            if !v.occluded(m.x, m.y, m.z) {
                consider(
                    (m.x - px).powi(2) + ((m.y - py) * 1.6).powi(2),
                    22.0,
                    Target::Moon(i),
                );
            }
        }
        if best.is_some() {
            return best.map(|b| b.1);
        }
        // the star is the CPU: which core sector is under the pointer
        let (sx, sy) = (px - v.star.0, py - v.star.1);
        if v.star.2 > 0.0 && sx * sx + sy * sy < v.star.2 * v.star.2 {
            let a = sy.atan2(sx);
            let k = (((a + PI).rem_euclid(TAU) / TAU * SECTORS as f32) as usize).min(SECTORS - 1);
            return Some(Target::Core(k));
        }
        let (dx, dy) = (px - v.c.0, v.c.1 - py);
        if dx * dx + dy * dy < v.r * v.r {
            // the planet is memory
            return Some(Target::Ring);
        }
        // ring plane hit
        if v.n[2].abs() > 0.05 {
            let pz = -(v.n[0] * dx + v.n[1] * dy) / v.n[2];
            let rr = (dx * dx + dy * dy + pz * pz).sqrt() / v.scale;
            if rr > 1.32 * v.r && rr < 2.42 * v.r {
                return Some(Target::Ring);
            }
        }
        None
    }

    pub fn set_hover(&mut self, p: Option<(f32, f32)>) {
        self.ptr = p;
        if let Some(p) = p {
            self.hover_at = p;
        }
        self.hover = p.and_then(|(x, y)| self.pick(x, y));
        if let Some(Target::Ship(i)) = self.hover {
            self.ships[i].scanned = true;
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Life {
    pub ring: f32,
    pub scale: f32,
    pub planet: f32,
    pub seed: f32,
    pub dissolve: f32,
    pub fade: f32,
    pub flare: f32,
    pub corrupt: f32,
}

impl Default for Life {
    fn default() -> Self {
        Life {
            ring: 1.0,
            scale: 1.0,
            planet: 1.0,
            seed: 0.0,
            dissolve: 0.0,
            fade: 1.0,
            flare: 0.0,
            corrupt: 0.0,
        }
    }
}

pub fn bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1}G", b / 1073741824.0)
    } else if b >= 1e6 {
        format!("{:.0}M", b / 1048576.0)
    } else {
        format!("{:.0}K", b / 1024.0)
    }
}

pub fn trim(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::MountInfo;

    pub fn hostile(pid: u32, kind: Kind, power: f32, cpu: f32, rss: u64) -> Hostile {
        Hostile {
            pid,
            start: 7,
            name: format!("p{pid}"),
            user: "u".into(),
            kind,
            power,
            cpu,
            rss,
            rss_rate: 0.0,
            io: 0.0,
            threads: 1,
            age: 1.0,
            remote: String::new(),
            core: 0,
        }
    }

    pub fn snap(t: f64, cpu: f32, mem: f32, hostiles: Vec<Hostile>) -> Snapshot {
        let mut pids: Vec<u32> = hostiles.iter().map(|h| h.pid).collect();
        pids.push(1);
        pids.sort();
        Snapshot {
            t,
            ncores: 4,
            cores: vec![cpu; 4],
            cpu,
            load1: cpu * 4.0,
            mem_total: 16 << 30,
            mem_used: ((16u64 << 30) as f32 * mem) as u64,
            mem_cache: 2 << 30,
            swap_total: 4 << 30,
            mounts: vec![MountInfo {
                path: "/".into(),
                total: 500 << 30,
                used: 200 << 30,
                io: 0.0,
            }],
            hostiles,
            pids,
            nprocs: 300,
            ..Default::default()
        }
    }

    fn run(b: &mut Battle, secs: f32) {
        for _ in 0..(secs / TICK) as usize {
            b.tick();
        }
    }

    /// Feed one snapshot per simulated second.
    fn play(b: &mut Battle, secs: u32, f: impl Fn(u32) -> Snapshot) {
        for i in 0..secs {
            b.feed(f(i));
            run(b, 1.0);
        }
    }

    #[test]
    fn hog_spawns_grows_and_dies_on_exit() {
        let mut b = Battle::new(1, Brain::default());
        play(&mut b, 10, |i| {
            snap(
                i as f64,
                0.1,
                0.4,
                vec![hostile(500, Kind::Hog, 0.03, 30.0, 1 << 20)],
            )
        });
        assert_eq!(b.phase, Phase::Calm);
        assert_eq!(b.ships.len(), 1);
        assert_eq!(b.ships[0].tier(), 1);
        // hunger grows: same process becomes a cruiser
        b.feed(snap(
            10.0,
            0.2,
            0.4,
            vec![hostile(500, Kind::Hog, 0.2, 300.0, 1 << 20)],
        ));
        assert_eq!(b.ships.len(), 1);
        assert_eq!(b.ships[0].tier(), 3);
        // process exits: ship destroyed, credited to the scheduler
        let mut s = snap(11.0, 0.1, 0.4, vec![]);
        s.pids = vec![1];
        b.feed(s);
        assert!(b.ships[0].dying > 0.0 && b.ships[0].exited);
        assert!(
            b.log
                .back()
                .unwrap()
                .contains("x p500[500] destroyed:sched")
        );
        run(&mut b, 2.0);
        assert!(b.ships.is_empty());
    }

    #[test]
    fn calm_war_victory_report() {
        let mut b = Battle::new(2, Brain::default());
        let gb = 1u64 << 30;
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        assert_eq!(b.phase, Phase::Calm);
        // hog takes the cpu: pressure rises, war after 5 s
        play(&mut b, 12, |i| {
            snap(
                10.0 + i as f64,
                0.92,
                0.5,
                vec![hostile(42, Kind::Hog, 0.2, 360.0, 2 * gb)],
            )
        });
        assert_eq!(b.phase, Phase::War);
        // it exits; pressure drops; 20 s later: victory with the freed totals
        play(&mut b, 25, |i| snap(22.0 + i as f64, 0.05, 0.4, vec![]));
        assert_eq!(b.phase, Phase::Victory);
        assert_eq!(b.war.kills.len(), 1);
        assert!(b.war.report[0].contains("VICTORY"));
        assert!(
            b.war.report[2].contains("2.0G ram 360% cpu"),
            "{:?}",
            b.war.report
        );
        assert_eq!(b.brain.wins, 1);
        assert_eq!(b.brain.wanted("p42"), 1);
        run(&mut b, 16.0);
        assert_eq!(b.phase, Phase::Calm);
    }

    #[test]
    fn thrash_means_defeat_then_reboot() {
        let mut b = Battle::new(3, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        play(&mut b, 8, |i| {
            let mut s = snap(
                10.0 + i as f64,
                0.5,
                0.97,
                vec![hostile(9, Kind::Leech, 0.9, 1.0, 14 << 30)],
            );
            s.swap_io = 900.0;
            s
        });
        assert_eq!(b.phase, Phase::Defeat);
        assert_eq!(b.brain.losses, 1);
        assert!(b.war.report[0].contains("DEFEAT"));
        assert!(
            b.war.report[3].contains("if kill p9[9] +14.0G ram"),
            "{:?}",
            b.war.report
        );
        play(&mut b, 11, |i| snap(30.0 + i as f64, 0.1, 0.4, vec![])); // the machine recovers
        assert_eq!(b.phase, Phase::Assemble);
    }

    #[test]
    fn oom_is_defeat() {
        let mut b = Battle::new(4, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        play(&mut b, 7, |i| snap(10.0 + i as f64, 0.95, 0.6, vec![]));
        assert_eq!(b.phase, Phase::War);
        let mut s = snap(20.0, 0.95, 0.9, vec![]);
        s.oom_kills = 1;
        b.feed(s);
        assert_eq!(b.phase, Phase::Defeat);
    }

    #[test]
    fn zombie_gets_a_rocket_and_reaper_credit() {
        let mut b = Battle::new(5, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        let z = hostile(991, Kind::Zombie, 0.01, 0.0, 0);
        b.feed(snap(10.0, 0.1, 0.4, vec![z.clone()]));
        assert!(b.rockets.iter().any(|r| r.target == Some((991, 7))));
        play(&mut b, 4, |i| {
            snap(11.0 + i as f64, 0.1, 0.4, vec![z.clone()])
        });
        let mut s = snap(16.0, 0.1, 0.4, vec![]);
        s.pids = vec![1];
        b.feed(s);
        assert!(b.log.back().unwrap().contains("x p991[991] reaped"));
    }

    #[test]
    fn intruder_starts_cloaked_and_triggers_war() {
        let mut b = Battle::new(6, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        let mut h = hostile(77, Kind::Intruder, 0.08, 0.0, 0);
        h.remote = "<- 45.12.12.12:54321".into();
        play(&mut b, 3, |i| {
            snap(10.0 + i as f64, 0.1, 0.4, vec![h.clone()])
        });
        assert_eq!(b.phase, Phase::Calm, "still a drifting scout");
        play(&mut b, 3, |i| {
            snap(13.0 + i as f64, 0.1, 0.4, vec![h.clone()])
        });
        assert_eq!(b.phase, Phase::War);
        assert!(b.ships.iter().any(|s| s.h.kind == Kind::Intruder));
    }

    #[test]
    fn caps_and_bounds_under_load() {
        let mut b = Battle::new(7, Brain::default());
        let many: Vec<Hostile> = (0..48)
            .map(|i| {
                hostile(
                    1000 + i,
                    [Kind::Hog, Kind::Leech, Kind::Miner, Kind::Zombie][i as usize % 4],
                    0.05,
                    50.0,
                    1 << 28,
                )
            })
            .collect();
        play(&mut b, 120, |i| snap(i as f64, 0.9, 0.8, many.clone()));
        assert!(b.ships.len() <= 48);
        assert!(
            b.shots.len() <= MAX_SHOTS
                && b.sparks.len() <= MAX_SPARKS
                && b.rockets.len() <= MAX_ROCKETS
        );
        assert!(b.defs.len() <= 8 + 6 + 2 + 1 + 3);
        for s in &b.ships {
            assert!(s.x.is_finite() && s.y.is_finite());
        }
    }

    #[test]
    fn deterministic() {
        let go = || {
            let mut b = Battle::new(9, Brain::default());
            play(&mut b, 40, |i| {
                let h = if i % 7 < 4 {
                    vec![hostile(5, Kind::Hog, 0.2, 200.0, 1 << 30)]
                } else {
                    vec![]
                };
                snap(i as f64, (i % 10) as f32 / 10.0, 0.5, h)
            });
            (
                b.phase,
                b.ships.len(),
                b.shots.len(),
                b.sparks.len(),
                b.rng.0,
                b.log.clone(),
            )
        };
        assert_eq!(go(), go());
    }

    #[test]
    fn core_sectors_agree_between_fire_and_hover() {
        let mut b = Battle::new(4, Brain::default());
        b.view.star = (900.0, 400.0, 80.0);
        for k in 0..SECTORS {
            // a point just inside the limb where core k's fire starts must hover as core k
            let (x, y) = b.view.core_pt(k).unwrap();
            let (x, y) = (900.0 + (x - 900.0) * 0.8, 400.0 + (y - 400.0) * 0.8);
            assert_eq!(b.pick(x, y), Some(Target::Core(k)), "sector {k}");
        }
        b.view.star.2 = 0.0; // behind the camera: no star, no core point
        assert!(b.view.core_pt(0).is_none());
    }

    #[test]
    fn hover_picks_ship_core_ring() {
        let mut b = Battle::new(10, Brain::default());
        play(&mut b, 10, |i| {
            snap(
                i as f64,
                0.1,
                0.4,
                vec![hostile(3, Kind::Hog, 0.2, 200.0, 1 << 20)],
            )
        });
        let (sx, sy) = (b.ships[0].x, b.ships[0].y);
        assert_eq!(b.pick(sx + 3.0, sy), Some(Target::Ship(0)));
        let c = b.view.c;
        assert!(matches!(b.pick(c.0, c.1 - 10.0), Some(Target::Ring)));
        // the star is the CPU: hovering it names a core sector
        b.view.star = (c.0 + 900.0, c.1, 60.0);
        b.ships.clear();
        assert!(matches!(
            b.pick(c.0 + 900.0, c.1 - 20.0),
            Some(Target::Core(_))
        ));
        let (rx, ry, _) = b.view.plane_pt(b.view.r * 1.6, 0.0);
        assert!(matches!(
            b.pick(rx, ry),
            Some(Target::Ring) | Some(Target::Def(_))
        ));
        assert_eq!(b.pick(-500.0, -500.0), None);
    }

    #[test]
    fn bench_tick() {
        let mut b = Battle::new(11, Brain::default());
        let many: Vec<Hostile> = (0..48)
            .map(|i| hostile(1000 + i, Kind::Hog, 0.02 + i as f32 / 200.0, 50.0, 1 << 28))
            .collect();
        play(&mut b, 20, |i| snap(i as f64, 0.9, 0.8, many.clone()));
        let t0 = std::time::Instant::now();
        let n = 3000;
        for i in 0..n {
            if i % 30 == 0 {
                b.feed(snap(20.0 + i as f64 / 30.0, 0.9, 0.8, many.clone()));
            }
            b.tick();
        }
        let us = t0.elapsed().as_secs_f64() * 1e6 / n as f64;
        eprintln!(
            "sim tick: {us:.1} us (48 hostiles, {} defenders)",
            b.defs.len()
        );
        assert!(us < 1000.0);
    }

    #[test]
    fn new_hostile_arrives_as_scout_then_warps_in() {
        let mut b = Battle::new(11, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        let h = hostile(77, Kind::Hog, 0.1, 150.0, 1 << 20);
        b.feed(snap(10.0, 0.3, 0.4, vec![h.clone()]));
        assert!(b.ships[0].scout > 0.0 && !b.ships[0].live());
        let (x0, y0) = (b.ships[0].x, b.ships[0].y);
        assert!(
            x0 > 0.0 && x0 < b.view.w && y0 > 0.0 && y0 < b.view.h,
            "scout must be on screen"
        );
        run(&mut b, SCOUT - 0.5);
        assert!(!b.ships[0].live());
        run(&mut b, 1.0);
        assert!(b.ships[0].live() && b.ships[0].warp > 0.0);
        // a process that exits while still a scout vanishes without a kill record
        let mut b = Battle::new(12, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        b.feed(snap(10.0, 0.3, 0.4, vec![h]));
        let mut s = snap(11.0, 0.1, 0.4, vec![]);
        s.pids = vec![1];
        b.feed(s);
        run(&mut b, 1.0);
        assert!(b.ships.is_empty() && b.war.kills.is_empty());
    }

    #[test]
    fn eaters_damage_their_resource_and_it_heals() {
        let gb = 1u64 << 30;
        let mut b = Battle::new(13, Brain::default());
        play(&mut b, 10, |i| snap(i as f64, 0.1, 0.4, vec![]));
        let mut miner = hostile(5, Kind::Miner, 0.1, 5.0, 0);
        miner.io = 80.0 * 1048576.0;
        let leech = hostile(6, Kind::Leech, 0.3, 1.0, 6 * gb);
        let hog = hostile(7, Kind::Hog, 0.2, 300.0, 1 << 20);
        play(&mut b, 8, |i| {
            let mut s = snap(
                10.0 + i as f64,
                0.5,
                0.6,
                vec![miner.clone(), leech.clone(), hog.clone()],
            );
            s.mounts[0].io = 80.0 * 1048576.0;
            s
        });
        assert!(
            b.scorch[0] > 0.2,
            "hog scorches core wedge 0: {:?}",
            b.scorch
        );
        assert!(b.scorch[7] < 0.01);
        assert!(b.bite[2] > 0.2, "leech bites the ring: {:?}", b.bite);
        assert!(b.moons[0].dmg > 0.3);
        // processes gone: marks fade
        play(&mut b, 12, |i| snap(18.0 + i as f64, 0.1, 0.4, vec![]));
        assert!(b.scorch[0] < 0.03 && b.bite[2] < 0.03 && b.moons[0].dmg < 0.03);
    }

    #[test]
    fn steering_arrives_and_settles_without_runaway() {
        let (mut p, mut v) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
        let mut top = 0.0f32;
        for _ in 0..(25.0 / TICK) as usize {
            (v, _) = steer(p, v, (500.0, 80.0), (0.0, 0.0), 95.0, amax(0), 0.7, TICK);
            p = (p.0 + v.0 * TICK, p.1 + v.1 * TICK);
            top = top.max((v.0 * v.0 + v.1 * v.1).sqrt());
        }
        assert!(
            (p.0 - 500.0).abs() < 3.0 && (p.1 - 80.0).abs() < 3.0,
            "{p:?}"
        );
        assert!((v.0 * v.0 + v.1 * v.1).sqrt() < 2.0);
        assert!(top <= 95.0 * 2.1, "never past the far-cruise cap: {top}");
        // heavier hulls change velocity more slowly
        let light = steer(
            (0.0, 0.0),
            (0.0, 0.0),
            (900.0, 0.0),
            (0.0, 0.0),
            95.0,
            amax(0),
            0.7,
            TICK,
        )
        .0;
        let heavy = steer(
            (0.0, 0.0),
            (0.0, 0.0),
            (900.0, 0.0),
            (0.0, 0.0),
            95.0,
            amax(4),
            0.7,
            TICK,
        )
        .0;
        assert!(heavy.0 < light.0 * 0.5);
    }

    #[test]
    fn lead_meets_a_moving_target() {
        let (p, tp, tv) = ((0.0, 0.0), (300.0, 0.0), (0.0, 100.0));
        let (aim, t) = lead(p, tp, tv, 650.0);
        let d = (aim.0 * aim.0 + aim.1 * aim.1).sqrt();
        let bolt = (aim.0 / d * 650.0 * t, aim.1 / d * 650.0 * t);
        let ship = (tp.0 + tv.0 * t, tp.1 + tv.1 * t);
        assert!((bolt.0 - ship.0).abs() < 1.0 && (bolt.1 - ship.1).abs() < 1.0);
    }

    #[test]
    fn ships_hold_station_and_bolts_push_them() {
        let mut b = Battle::new(14, Brain::default());
        play(&mut b, 20, |i| {
            snap(
                i as f64,
                0.1,
                0.4,
                vec![hostile(9, Kind::Hog, 0.03, 30.0, 1 << 20)],
            )
        });
        run(&mut b, 10.0);
        let s = &b.ships[0];
        assert!(
            s.x > 0.0 && s.x < b.view.w && s.y > 0.0 && s.y < b.view.h,
            "holds station on screen under fire: {} {}",
            s.x,
            s.y
        );
        assert!(
            (s.vx * s.vx + s.vy * s.vy).sqrt() < 95.0,
            "no runaway: {} {}",
            s.vx,
            s.vy
        );
        let (x, y) = (s.x, s.y);
        let shield = s.shield;
        b.shots.clear(); // only our bolt in flight
        let vx0 = b.ships[0].vx;
        b.shot((x - 300.0, y), (x, y), (0.0, 0.0), Some((9, 7)), P_SHOT_D);
        let mut kicked = 0.0f32;
        for _ in 0..60 {
            b.shots_tick();
            kicked = kicked.max(b.ships[0].vx - vx0); // shots_tick moves no ship: only the kick
        }
        assert!(b.shots.is_empty());
        assert!(
            b.ships[0].shield != shield,
            "bolt hit (shield drops, or resets on stagger)"
        );
        assert!(kicked > 5.0, "knockback along the bolt: {kicked}");
    }
}
