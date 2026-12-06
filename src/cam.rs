//! The solar system in world units and the 3D camera that films it.
//!
//! World: the star (CPU) sits at the origin, the ringed planet (RAM) orbits it
//! on the ecliptic (y = 0), disk moons orbit the planet, the wormhole gate
//! (network) stands far out, the asteroid belt (processes) lies between.
//! Everything is a pure function of time, so the sim stays deterministic.
//!
//! Camera: a spring-driven rig (target, yaw, pitch, log distance) steered
//! either by the cinematic `Director` or by the user (pointer + wheel).

use std::f32::consts::{PI, TAU};

pub type V3 = [f32; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn mul(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn norm(a: V3) -> V3 {
    mul(a, 1.0 / dot(a, a).sqrt().max(1e-9))
}

// ---------------------------------------------------------------- world

pub const STAR_R: f32 = 2.4;
pub const PLANET_R: f32 = 1.0;
pub const PLANET_ORBIT: f32 = 9.0;
pub const MOON_R: f32 = 0.45;
pub const GATE_R: f32 = 2.0;
pub const GATE_ORBIT: f32 = 13.0;
pub const MAX_MOONS: usize = 4;
/// The ring's outer edge (swap ring) in planet radii, as drawn by the shader.
#[cfg(test)]
pub const RING_OUT: f32 = 2.62;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Body {
    Star,
    Planet,
    Moon(usize),
    Gate,
    /// the middle of star, planet and gate (wide shots)
    System,
}

#[derive(Clone, Debug)]
pub struct World {
    pub star: V3,
    pub planet: V3,
    /// the planet's spin axis = ring-plane normal (world space, tilted)
    pub axis: V3,
    pub moons: Vec<V3>,
    pub gate: V3,
    /// the gate faces the star
    pub gate_n: V3,
}

impl World {
    /// Body positions at orbital time `t` (seconds, already scaled by `speed`).
    pub fn at(t: f32, n_moons: usize) -> World {
        let pa = 0.6 + t * 0.0045; // planet: one lap every ~23 minutes
        let planet = [pa.cos() * PLANET_ORBIT, 0.0, pa.sin() * PLANET_ORBIT];
        let tilt = 0.40f32; // ~23 degrees, Saturn-like
        let axis = norm([tilt.sin() * 0.6, tilt.cos(), tilt.sin() * 0.8]);
        // moons orbit in the ring plane, outside the rings
        let e1 = norm(cross(axis, [0.0, 0.0, 1.0]));
        let e2 = cross(axis, e1);
        let moons = (0..n_moons.min(MAX_MOONS))
            .map(|i| {
                let r = 3.3 + 0.75 * i as f32;
                let a = i as f32 * 2.1 + t * 0.09 / (1.0 + i as f32 * 0.6);
                add(planet, add(mul(e1, a.cos() * r), mul(e2, a.sin() * r)))
            })
            .collect();
        // the gate keeps station a little ahead of the planet, so star, planet, moons
        // and gate always sit together and fit in one shot
        let ga = pa + 1.15;
        let gate = [ga.cos() * GATE_ORBIT, 1.0, ga.sin() * GATE_ORBIT];
        World {
            star: [0.0; 3],
            planet,
            axis,
            moons,
            gate,
            gate_n: norm(mul(gate, -1.0)),
        }
    }

    pub fn pos(&self, b: Body) -> V3 {
        match b {
            Body::Star => self.star,
            Body::Planet => self.planet,
            Body::Moon(i) => self.moons.get(i).copied().unwrap_or(self.planet),
            Body::Gate => self.gate,
            Body::System => mul(add(add(self.star, self.planet), self.gate), 1.0 / 3.0),
        }
    }

    pub fn radius(b: Body) -> f32 {
        match b {
            Body::Star => STAR_R,
            Body::Planet => PLANET_R,
            Body::Moon(_) => MOON_R,
            Body::Gate => GATE_R,
            Body::System => 0.0,
        }
    }

    pub fn bodies(&self) -> Vec<Body> {
        let mut v = vec![Body::Star, Body::Planet, Body::Gate];
        v.extend((0..self.moons.len()).map(Body::Moon));
        v
    }

    /// Solid spheres that hide what is behind them (the gate is open).
    fn solids(&self) -> impl Iterator<Item = (V3, f32)> + '_ {
        [(self.star, STAR_R), (self.planet, PLANET_R)]
            .into_iter()
            .chain(self.moons.iter().map(|m| (*m, MOON_R)))
    }
}

// ---------------------------------------------------------------- camera

/// A pinhole camera. Screen px: x right, y down, (cx, cy) on the optical axis.
#[derive(Clone, Debug)]
pub struct Cam {
    pub eye: V3,
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
    /// focal length in px
    pub f: f32,
    pub cx: f32,
    pub cy: f32,
}

/// Vertical field of view (radians).
pub const FOV: f32 = 0.70;

impl Cam {
    /// Orbit camera: looks at `target` from `dist` away at `yaw`/`pitch`.
    pub fn orbit(target: V3, yaw: f32, pitch: f32, dist: f32, center: (f32, f32), h: f32) -> Cam {
        let off = [
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            pitch.cos() * yaw.cos(),
        ];
        let eye = add(target, mul(off, dist));
        let fwd = norm(sub(target, eye));
        let right = norm(cross(fwd, [0.0, 1.0, 0.0]));
        let up = cross(right, fwd);
        Cam {
            eye,
            right,
            up,
            fwd,
            f: h * 0.5 / (FOV * 0.5).tan(),
            cx: center.0,
            cy: center.1,
        }
    }

    /// World point -> (screen x, screen y, depth along the view axis). None if behind.
    pub fn project(&self, p: V3) -> Option<(f32, f32, f32)> {
        let d = sub(p, self.eye);
        let z = dot(d, self.fwd);
        if z < 0.05 {
            return None;
        }
        Some((
            self.cx + dot(d, self.right) * self.f / z,
            self.cy - dot(d, self.up) * self.f / z,
            z,
        ))
    }

    /// Ray through screen px (unit direction).
    #[cfg(test)]
    pub fn ray(&self, x: f32, y: f32) -> V3 {
        norm(add(
            mul(self.fwd, self.f),
            add(mul(self.right, x - self.cx), mul(self.up, self.cy - y)),
        ))
    }

    /// World vector -> camera space (x right, y up, z toward the viewer).
    pub fn to_cam(&self, v: V3) -> V3 {
        [dot(v, self.right), dot(v, self.up), -dot(v, self.fwd)]
    }

    /// Projected radius (px) of a sphere at depth z.
    pub fn px(&self, r: f32, z: f32) -> f32 {
        r * self.f / z.max(0.05)
    }

    /// Is world point p hidden behind one of the solid bodies?
    pub fn occluded(&self, w: &World, p: V3) -> bool {
        let d = sub(p, self.eye);
        let len = dot(d, d).sqrt();
        let dir = mul(d, 1.0 / len.max(1e-6));
        w.solids().any(|(c, r)| {
            let oc = sub(self.eye, c);
            let b = dot(oc, dir);
            let disc = b * b - (dot(oc, oc) - r * r);
            disc > 0.0 && {
                let t = -b - disc.sqrt();
                t > 0.0 && t < len - 1e-3
            }
        })
    }
}

// ---------------------------------------------------------------- springs

/// Critically damped spring: glides to its goal without overshoot.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
}

impl Spring {
    pub fn new(x: f32) -> Spring {
        Spring { x, v: 0.0 }
    }
    pub fn step(&mut self, goal: f32, w: f32, dt: f32) {
        // exact solution of x'' = w^2 (g - x) - 2 w x' over dt (stable at any dt)
        let e = (-w * dt).exp();
        let d = self.x - goal;
        let c = self.v + w * d;
        self.x = goal + (d + c * dt) * e;
        self.v = (c - w * (d + c * dt)) * e;
    }
}

fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

// ---------------------------------------------------------------- shots

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shot {
    Tour,
    RingPlane,
    Battle,
    TopDown,
    StarClose,
    GateWatch,
    MoonFly,
    Overview,
    PullBack,
}

impl Shot {
    pub const ALL: [Shot; 9] = [
        Shot::Tour,
        Shot::RingPlane,
        Shot::Battle,
        Shot::TopDown,
        Shot::StarClose,
        Shot::GateWatch,
        Shot::MoonFly,
        Shot::Overview,
        Shot::PullBack,
    ];
    pub fn name(self) -> String {
        format!("{self:?}").to_lowercase()
    }
    pub fn title(self) -> &'static str {
        match self {
            Shot::Tour => "ORBIT . MEMORY WORLD",
            Shot::RingPlane => "RING PLANE . RAM",
            Shot::Battle => "THEATRE OF WAR",
            Shot::TopDown => "ZENITH . ABOVE THE RING",
            Shot::StarClose => "THE STAR . CPU",
            Shot::GateWatch => "THE GATE . NETWORK",
            Shot::MoonFly => "MOON FLYBY . DISKS",
            Shot::Overview => "OVERVIEW . EVERY WORLD",
            Shot::PullBack => "THE SYSTEM",
        }
    }
    /// Shots that keep the planet (where the battle is fought) in frame.
    fn planet_framed(self) -> bool {
        matches!(
            self,
            Shot::Tour
                | Shot::RingPlane
                | Shot::Battle
                | Shot::TopDown
                | Shot::MoonFly
                | Shot::Overview
        )
    }
    /// (focus, pitch, distance, yaw drift rad/s)
    fn frame(self) -> (Body, f32, f32, f32) {
        match self {
            Shot::Tour => (Body::Planet, 0.34, 7.6, 0.030),
            Shot::RingPlane => (Body::Planet, 0.05, 5.6, 0.018),
            Shot::Battle => (Body::Planet, 0.20, 9.0, 0.012),
            Shot::TopDown => (Body::Planet, 1.32, 10.5, 0.020),
            Shot::StarClose => (Body::Star, 0.16, 11.0, 0.022),
            Shot::GateWatch => (Body::Gate, 0.22, 11.0, 0.030),
            Shot::MoonFly => (Body::Moon(0), 0.22, 3.4, 0.050),
            Shot::Overview => (Body::System, 0.42, 25.0, 0.012),
            Shot::PullBack => (Body::System, 0.62, 34.0, 0.008),
        }
    }
}

/// Mood of the sim, as far as the camera cares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mood {
    Boot,
    Calm,
    War,
    End,
}

/// Who holds the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Director,
    Manual,
}

pub struct Rig {
    tx: Spring,
    ty: Spring,
    tz: Spring,
    yaw: Spring,
    pitch: Spring,
    ldist: Spring,
    pub shot: Shot,
    shot_t: f32,
    shot_len: f32,
    /// yaw offset of this shot from the sunward side of its focus
    yoff: f32,
    mood: Mood,
    rng: u64,
    pub mode: Mode,
    /// body the user clicked (manual focus)
    pub focus: Body,
    /// manual yaw (integrated from the pointer), held pitch, fixed distance (snapshots)
    myaw: f32,
    mpitch: f32,
    mdist: Option<f32>,
    /// seconds since the last cut (drives the title card)
    pub since_cut: f32,
    /// which moon the moon flyby visits
    moon: usize,
}

impl Rig {
    pub fn new(w: &World, seed: u64) -> Rig {
        let (b, pitch, dist, _) = Shot::Tour.frame();
        let p = w.pos(b);
        let yaw0 = sun_yaw(w, b) + 0.7;
        Rig {
            tx: Spring::new(p[0]),
            ty: Spring::new(p[1]),
            tz: Spring::new(p[2]),
            yaw: Spring::new(yaw0),
            pitch: Spring::new(pitch),
            ldist: Spring::new((dist * 1.6).ln()),
            shot: Shot::Tour,
            shot_t: 0.0,
            shot_len: 30.0,
            yoff: 0.7,
            mood: Mood::Boot,
            rng: seed | 1,
            mode: Mode::Director,
            focus: Body::Planet,
            myaw: yaw0,
            mpitch: pitch,
            mdist: None,
            since_cut: 99.0,
            moon: 0,
        }
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    fn cut(&mut self, s: Shot) {
        if s != self.shot {
            self.since_cut = 0.0;
        }
        self.shot = s;
        self.shot_t = 0.0;
        self.shot_len = 16.0 + self.rand() * 12.0;
        // film the lit side: a random angle off the sunward direction, either side
        let side = if self.rand() < 0.5 { -1.0 } else { 1.0 };
        let wide = matches!(s, Shot::Overview | Shot::PullBack);
        self.yoff = side
            * if wide {
                0.15 + 0.35 * self.rand()
            } else {
                0.45 + 0.75 * self.rand()
            };
    }

    fn next_shot(&mut self, ships: bool, moons: usize) -> Shot {
        // the overview (every world in one frame) comes up most often
        let pool: &[Shot] = &[
            Shot::Overview,
            Shot::Tour,
            Shot::Overview,
            Shot::RingPlane,
            Shot::StarClose,
            Shot::Overview,
            Shot::TopDown,
            Shot::GateWatch,
            Shot::MoonFly,
            Shot::PullBack,
        ];
        for _ in 0..8 {
            let s = pool[(self.rand() * pool.len() as f32) as usize % pool.len()];
            if s == self.shot || (s == Shot::MoonFly && moons == 0) {
                continue;
            }
            if s == Shot::MoonFly {
                self.moon = (self.rand() * moons as f32) as usize % moons;
            }
            // with ships around, keep the battlefield (the planet) on screen
            if ships && !s.planet_framed() {
                continue;
            }
            return s;
        }
        Shot::Tour
    }

    /// Director: pick and play shots from the sim's mood.
    pub fn direct(&mut self, mood: Mood, ships: bool, moons: usize) {
        if mood != self.mood {
            self.mood = mood;
            match mood {
                Mood::War => self.cut(Shot::Battle),
                Mood::End => self.cut(Shot::PullBack),
                Mood::Calm => self.cut(Shot::Tour),
                Mood::Boot => self.cut(Shot::Tour),
            }
        } else if self.shot_t > self.shot_len {
            let s = match mood {
                Mood::War => {
                    if self.shot == Shot::Battle {
                        [Shot::RingPlane, Shot::Overview, Shot::Tour, Shot::TopDown]
                            [(self.rand() * 4.0) as usize % 4]
                    } else {
                        Shot::Battle
                    }
                }
                Mood::Boot | Mood::End => self.shot,
                Mood::Calm => self.next_shot(ships, moons),
            };
            self.cut(s);
        } else if ships && !self.shot.planet_framed() && self.shot_t > 4.0 {
            // a hostile showed up while we were sightseeing: go back to the planet
            self.cut(Shot::Tour);
        }
    }

    /// Advance the rig. `user`: pointer (-1..1, -1..1) while the user steers;
    /// `zoom`: user zoom multiplier (1 = shot default, <1 = closer); `pace`: <1 when idle/battery.
    pub fn step(&mut self, dt: f32, w: &World, user: Option<(f32, f32)>, zoom: f32, pace: f32) {
        self.shot_t += dt;
        self.since_cut += dt;
        let (body, pitch, dist, drift) = match self.mode {
            Mode::Director => {
                let (b, p, d, dr) = self.shot.frame();
                (b, p, d, dr)
            }
            Mode::Manual => {
                let d = self.mdist.unwrap_or(match self.focus {
                    Body::Star => 11.0,
                    Body::Planet => 7.6,
                    Body::Moon(_) => 3.4,
                    Body::Gate => 11.0,
                    Body::System => 25.0,
                });
                (self.focus, self.mpitch, d, 0.0)
            }
        };
        let body = match body {
            Body::Moon(_) if self.mode == Mode::Director => Body::Moon(self.moon),
            b => b,
        };
        let body = match body {
            Body::Moon(i) if i >= w.moons.len() => Body::Planet,
            b => b,
        };
        let goal = w.pos(body);
        let (yaw_goal, pitch_goal, wk) = match (self.mode, user) {
            (Mode::Manual, Some((ux, uy))) => {
                // pointer = joystick: x turns the camera around the focus, y tilts it
                self.myaw += ux * 0.55 * dt;
                self.mpitch = (0.45 - uy * 0.95).clamp(-0.17, 1.45);
                (self.myaw, self.mpitch, 2.6)
            }
            (Mode::Manual, None) => (self.myaw, self.mpitch, 2.6),
            (Mode::Director, _) => {
                self.myaw = self.yaw.x;
                self.mpitch = self.pitch.x;
                let base = sun_yaw(w, body) + self.yoff;
                let yaw = base + drift * self.shot_t * pace;
                // planet shots: never film the rings edge-on by accident (the axis is tilted)
                let pitch = match (body, self.shot) {
                    (Body::Planet, Shot::RingPlane) => ring_pitch(w.axis, yaw, pitch, 0.06, true),
                    (Body::Planet, _) => ring_pitch(w.axis, yaw, pitch, 0.30, false),
                    _ => pitch,
                };
                (yaw, pitch, 0.55)
            }
        };
        let yaw_goal = self.yaw.x + wrap(yaw_goal - self.yaw.x);
        let w_t = if self.mode == Mode::Manual { 2.4 } else { 0.7 };
        self.tx.step(goal[0], w_t, dt);
        self.ty.step(goal[1], w_t, dt);
        self.tz.step(goal[2], w_t, dt);
        self.yaw.step(yaw_goal, wk, dt);
        self.pitch.step(pitch_goal, wk, dt);
        self.ldist
            .step((dist * zoom).max(0.3).ln(), wk.min(1.6), dt);
    }

    pub fn cam(&self, center: (f32, f32), h: f32) -> Cam {
        Cam::orbit(
            [self.tx.x, self.ty.x, self.tz.x],
            self.yaw.x,
            self.pitch.x,
            self.ldist.x.exp(),
            center,
            h,
        )
    }

    /// Fly to the clicked body and hold it (manual mode).
    pub fn focus_on(&mut self, b: Body) {
        self.focus = b;
        self.mode = Mode::Manual;
        self.mdist = None;
    }

    /// Director-only click: cut to the shot about that world (the user never steers).
    pub fn request(&mut self, b: Body) {
        let s = match b {
            Body::Star => Shot::StarClose,
            Body::Planet => Shot::Tour,
            Body::Moon(i) => {
                self.moon = i;
                Shot::MoonFly
            }
            Body::Gate => Shot::GateWatch,
            Body::System => Shot::Overview,
        };
        self.mode = Mode::Director;
        self.since_cut = 0.0;
        self.cut(s);
        self.shot_len = 30.0;
    }

    /// Hold a fixed pose (snapshots): look at `b` from yaw/pitch/dist.
    pub fn pose(&mut self, b: Body, yaw: f32, pitch: f32, dist: f32) {
        self.focus_on(b);
        (self.myaw, self.mpitch, self.mdist) = (yaw, pitch, Some(dist));
    }

    /// Play a director shot from its start (snapshots), as if the mood were `mood`.
    pub fn play(&mut self, s: Shot, mood: Mood) {
        self.mode = Mode::Director;
        self.mood = mood;
        self.cut(s);
        self.shot_len = 1e9;
    }

    /// Jump the springs to their goals (no glide), e.g. for a still frame.
    pub fn settle(&mut self, w: &World, zoom: f32) {
        for _ in 0..4 {
            self.shot_t -= 30.0;
            self.step(30.0, w, None, zoom, 1.0);
        }
    }
}

/// Adjust pitch so the camera sees the ring plane at `want` radians of elevation
/// (at least `want` unless `exact`).
fn ring_pitch(axis: V3, yaw: f32, mut pitch: f32, want: f32, exact: bool) -> f32 {
    for _ in 0..4 {
        let off = [
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            pitch.cos() * yaw.cos(),
        ];
        let e = dot(off, axis).clamp(-1.0, 1.0).asin();
        if exact || e < want {
            pitch = (pitch + want - e).clamp(-0.6, 1.45);
        }
    }
    pitch
}

/// Camera yaw that looks at `b` from the star's side (the star itself: any side).
fn sun_yaw(w: &World, b: Body) -> f32 {
    let d = sub(w.star, w.pos(b));
    if b == Body::System {
        // wide shots look from the far side of the gate, so it sits behind the worlds
        let d = sub(w.pos(b), w.gate);
        return d[0].atan2(d[2]);
    }
    if b == Body::Star || dot(d, d) < 1e-6 {
        return 0.6;
    }
    d[0].atan2(d[2])
}

/// Which body is under screen point (x, y)? Nearest first; tiny bodies get a minimum hit radius.
pub fn pick(cam: &Cam, w: &World, x: f32, y: f32) -> Option<Body> {
    w.bodies()
        .into_iter()
        .filter_map(|b| {
            let (px, py, z) = cam.project(w.pos(b))?;
            let r = cam.px(World::radius(b), z).max(22.0);
            let d = (px - x).hypot(py - y);
            (d < r).then_some((b, z))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(b, _)| b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: V3, b: V3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3)
    }

    #[test]
    fn project_then_ray_points_back() {
        let c = Cam::orbit([3.0, 0.5, -2.0], 0.7, 0.3, 9.0, (960.0, 540.0), 1080.0);
        let p = [4.0, 1.0, -1.0];
        let (x, y, _) = c.project(p).unwrap();
        let r = c.ray(x, y);
        assert!(close(r, norm(sub(p, c.eye))));
        // the target lands on the optical axis
        let (tx, ty, tz) = c.project([3.0, 0.5, -2.0]).unwrap();
        assert!((tx - 960.0).abs() < 0.01 && (ty - 540.0).abs() < 0.01 && (tz - 9.0).abs() < 0.01);
        assert!(c.project(c.eye).is_none());
    }

    #[test]
    fn star_hides_what_is_behind_it() {
        let w = World::at(0.0, 0);
        let c = Cam::orbit([0.0; 3], 0.0, 0.0, 20.0, (960.0, 540.0), 1080.0);
        // straight behind the star (eye is on +z)
        assert!(c.occluded(&w, [0.0, 0.0, -10.0]));
        assert!(!c.occluded(&w, [0.0, 0.0, 10.0]));
        assert!(!c.occluded(&w, [0.0, 8.0, -10.0]));
    }

    #[test]
    fn spring_settles_without_overshoot() {
        let mut s = Spring::new(0.0);
        let mut max = 0.0f32;
        for _ in 0..600 {
            s.step(1.0, 2.0, 1.0 / 30.0);
            max = max.max(s.x);
        }
        assert!(max <= 1.0 + 1e-4, "overshoot {max}");
        assert!((s.x - 1.0).abs() < 1e-3);
        // big dt stays stable
        let mut s = Spring::new(0.0);
        s.step(1.0, 3.0, 5.0);
        assert!(s.x.is_finite() && s.x <= 1.0 + 1e-4);
    }

    #[test]
    fn world_is_deterministic_and_ordered() {
        let a = World::at(123.0, 3);
        let b = World::at(123.0, 3);
        assert!(close(a.planet, b.planet) && close(a.moons[2], b.moons[2]));
        let d = dot(a.planet, a.planet).sqrt();
        assert!((d - PLANET_ORBIT).abs() < 1e-3);
        // moons clear the rings
        for m in &a.moons {
            let r = dot(sub(*m, a.planet), sub(*m, a.planet)).sqrt();
            assert!(r > RING_OUT + MOON_R);
        }
    }

    #[test]
    fn director_cuts_to_battle_on_war_and_back_to_the_planet_with_ships() {
        let w = World::at(0.0, 2);
        let mut r = Rig::new(&w, 7);
        r.direct(Mood::Calm, false, 2);
        r.direct(Mood::War, true, 2);
        assert_eq!(r.shot, Shot::Battle);
        r.direct(Mood::Calm, true, 2);
        for _ in 0..2000 {
            r.step(0.1, &w, None, 1.0, 1.0);
            r.direct(Mood::Calm, true, 2);
            assert!(r.shot.planet_framed() || r.shot_t <= 4.0);
        }
    }

    #[test]
    fn overview_frames_every_world() {
        let w = World::at(500.0, 4);
        let mut r = Rig::new(&w, 3);
        r.play(Shot::Overview, Mood::Calm);
        r.settle(&w, 1.0);
        let c = r.cam((960.0, 540.0), 1080.0);
        for b in w.bodies() {
            let (x, y, _) = c.project(w.pos(b)).unwrap();
            assert!(
                (0.0..1920.0).contains(&x) && (0.0..1080.0).contains(&y),
                "{b:?} at {x},{y}"
            );
        }
    }

    #[test]
    fn director_click_cuts_to_that_world() {
        let w = World::at(0.0, 3);
        let mut r = Rig::new(&w, 5);
        r.request(Body::Moon(2));
        assert_eq!(
            (r.shot, r.mode, r.since_cut),
            (Shot::MoonFly, Mode::Director, 0.0)
        );
        r.request(Body::Gate);
        assert_eq!(r.shot, Shot::GateWatch);
    }

    #[test]
    fn planet_shots_keep_the_rings_open() {
        let w = World::at(0.0, 0);
        for k in 0..64 {
            let yaw = k as f32 / 64.0 * TAU;
            let p = ring_pitch(w.axis, yaw, 0.0, 0.30, false);
            let off = [p.cos() * yaw.sin(), p.sin(), p.cos() * yaw.cos()];
            assert!(dot(off, w.axis).asin() >= 0.29, "yaw {yaw}");
        }
    }

    #[test]
    fn pick_finds_the_planet_under_the_cursor() {
        let w = World::at(0.0, 1);
        let c = Cam::orbit(w.planet, 0.3, 0.2, 8.0, (960.0, 540.0), 1080.0);
        assert_eq!(pick(&c, &w, 960.0, 540.0), Some(Body::Planet));
        assert_eq!(pick(&c, &w, 5.0, 5.0), None);
    }
}
