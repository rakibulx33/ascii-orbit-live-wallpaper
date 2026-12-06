//! Stamps the battle into the RGBA8 overlay texture, one texel per character
//! cell: R = glyph (ASCII - 32, 0 = none), G = palette slot, B = brightness,
//! A = flags (bit 0: blank the scene under this cell, for HUD / tooltips).

use crate::feed::{Kind, TIER_NAMES};
use crate::sim::*;

pub const F_BLANK: u8 = 1;
/// Flag bit 1: dim the scene under this cell (smoked glass behind panels).
pub const F_DIM: u8 = 2;
/// Flag bit 2: lightly dim the scene under this cell (glass behind status text).
pub const F_GLASS: u8 = 4;
/// Rows of the top-right system map.
pub const MAP_H: i32 = 15;
const RAMP: &[u8] = b" .:-=+*#%@";

pub struct Canvas<'a> {
    pub buf: &'a mut [u8],
    pub cols: usize,
    pub rows: usize,
    pub cw: f32,
    pub ch: f32,
    /// opacity of everything drawn next (panels fade while they move)
    pub gain: f32,
}

impl Canvas<'_> {
    pub fn cell(&mut self, c: i32, r: i32, ch: u8, pal: u8, bright: f32) {
        if c < 0
            || r < 0
            || c as usize >= self.cols
            || r as usize >= self.rows
            || !(33..=126).contains(&ch)
        {
            return;
        }
        let i = (r as usize * self.cols + c as usize) * 4;
        self.buf[i] = ch - 32;
        self.buf[i + 1] = pal;
        self.buf[i + 2] = ((bright * self.gain).clamp(0.0, 1.0) * 255.0) as u8;
    }
    pub fn blank(&mut self, c: i32, r: i32) {
        if self.gain > 0.5
            && c >= 0
            && r >= 0
            && (c as usize) < self.cols
            && (r as usize) < self.rows
        {
            let i = (r as usize * self.cols + c as usize) * 4;
            self.buf[i] = 0;
            self.buf[i + 3] |= F_BLANK;
        }
    }
    pub fn dim(&mut self, c: i32, r: i32) {
        if self.gain > 0.3
            && c >= 0
            && r >= 0
            && (c as usize) < self.cols
            && (r as usize) < self.rows
        {
            let i = (r as usize * self.cols + c as usize) * 4;
            self.buf[i + 3] |= F_DIM;
        }
    }
    pub fn glass(&mut self, c: i32, r: i32) {
        if self.gain > 0.3
            && c >= 0
            && r >= 0
            && (c as usize) < self.cols
            && (r as usize) < self.rows
        {
            let i = (r as usize * self.cols + c as usize) * 4;
            self.buf[i + 3] |= F_GLASS;
        }
    }
    pub fn put(&mut self, x: f32, y: f32, ch: u8, pal: u8, bright: f32) {
        if x.is_finite() && y.is_finite() {
            self.cell(
                (x / self.cw).floor() as i32,
                (y / self.ch).floor() as i32,
                ch,
                pal,
                bright,
            );
        }
    }
    /// Text starting at a cell. Spaces leave the scene visible unless `opaque`.
    pub fn text(&mut self, c: i32, r: i32, s: &str, pal: u8, bright: f32, opaque: bool) {
        for (i, b) in s.bytes().enumerate() {
            let cc = c + i as i32;
            if opaque {
                self.blank(cc, r);
            }
            self.cell(
                cc,
                r,
                if b.is_ascii_graphic() { b } else { b' ' },
                pal,
                bright,
            );
        }
    }
    /// Text centred on a pixel.
    pub fn label(&mut self, x: f32, y: f32, s: &str, pal: u8, bright: f32) {
        let c = (x / self.cw).floor() as i32 - s.len() as i32 / 2;
        self.text(c, (y / self.ch).floor() as i32, s, pal, bright, false);
    }
    pub fn sprite(&mut self, x: f32, y: f32, lines: &[&str], pal: u8, bright: f32, flip: bool) {
        let r0 = (y / self.ch).floor() as i32 - lines.len() as i32 / 2;
        for (k, l) in lines.iter().enumerate() {
            let c0 = (x / self.cw).floor() as i32 - l.len() as i32 / 2;
            let bytes = l.as_bytes();
            for i in 0..bytes.len() {
                let b = if flip {
                    mirror(bytes[bytes.len() - 1 - i])
                } else {
                    bytes[i]
                };
                self.cell(c0 + i as i32, r0 + k as i32, b, pal, bright);
            }
        }
    }
}

/// Speed streak behind a moving ship: longer and denser the faster it flies,
/// with an engine flicker at the nozzle while it burns hard.
fn streak(cv: &mut Canvas, v: &View, s: &Ship, (x, y): (f32, f32), pal: u8, b: f32, t: f32) {
    let sc = v.r / 232.0;
    let sp = (s.vx * s.vx + s.vy * s.vy).sqrt();
    if sp < 30.0 * sc {
        return;
    }
    let (ux, uy) = (s.vx / sp, s.vy / sp);
    let art = art(s.h.kind, s.tier());
    let hw = art.iter().map(|l| l.len()).max().unwrap_or(1) as f32 / 2.0;
    let hh = art.len() as f32 / 2.0;
    // one cell per step along the motion, starting just behind the hull
    let step = 1.0 / (ux.abs() / v.cw).max(uy.abs() / v.ch);
    let start = hw * v.cw * ux.abs() + hh * v.ch * uy.abs() + step * 0.5;
    let n = ((sp / (40.0 * sc)) as i32).clamp(1, 8);
    let line = if ux.abs() > 2.0 * uy.abs() {
        if sp > 200.0 * sc { b'=' } else { b'-' }
    } else if uy.abs() > 2.0 * ux.abs() {
        b':'
    } else if ux * uy > 0.0 {
        b'\\'
    } else {
        b'/'
    };
    for k in 0..n {
        let d = start + step * k as f32;
        let g = if k == 0 && s.thrust > 0.6 && (t * 6.0) as i32 % 2 == 0 {
            b'*'
        } else if k == n - 1 && n > 2 {
            b'.'
        } else {
            line
        };
        let f = 1.0 - k as f32 / n as f32;
        cv.put(
            x - ux * d,
            y - uy * d,
            g,
            if k == 0 && g == b'*' { P_FIRE } else { pal },
            b * (0.15 + 0.5 * f),
        );
    }
}

/// Bursts of bolts from `from` to `to`: muzzle flash, a head with a short tail, an impact
/// spark. `share` (0..1) makes them faster, denser and more frequent.
#[allow(clippy::too_many_arguments)]
fn bolts(
    cv: &mut Canvas,
    v: &View,
    from: (f32, f32),
    to: (f32, f32),
    pal: u8,
    base: f32,
    share: f32,
    seed: f32,
    t: f32,
) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < v.cw * 3.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    // one cell along the bolt's direction, in px
    let cell = 1.0 / (ux.abs() / v.cw).max(uy.abs() / v.ch);
    let g = dir_glyph(dx, dy);
    let speed = 420.0 * (0.7 + share);
    let flight = len / speed;
    let cycle = flight + 0.6 + 1.4 * (1.0 - share);
    let n = 1 + (share * 2.5) as i32;
    for k in 0..n {
        let age = (t + seed - k as f32 * 0.14).rem_euclid(cycle);
        if age < 0.06 {
            cv.put(
                from.0 + ux * cell,
                from.1 + uy * cell,
                b'+',
                pal,
                base * 1.3,
            ); // muzzle
        }
        if age > flight {
            if age < flight + 0.08 {
                cv.put(to.0 - ux * cell, to.1 - uy * cell, b'*', pal, base * 1.4); // hit
            }
            continue;
        }
        let d = age * speed;
        let (x, y) = (from.0 + ux * d, from.1 + uy * d);
        cv.put(x, y, b'o', pal, base * 1.5);
        for j in 1..3 {
            let back = cell * j as f32;
            if d > back {
                cv.put(
                    x - ux * back,
                    y - uy * back,
                    g,
                    pal,
                    base * (1.0 - 0.3 * j as f32),
                );
            }
        }
    }
}

/// The line glyph closest to a screen direction (y down).
fn dir_glyph(dx: f32, dy: f32) -> u8 {
    if dx.abs() > 2.0 * dy.abs() {
        b'-'
    } else if dy.abs() > 2.0 * dx.abs() {
        b'|'
    } else if dx * dy > 0.0 {
        b'\\'
    } else {
        b'/'
    }
}

fn mirror(b: u8) -> u8 {
    match b {
        b'>' => b'<',
        b'<' => b'>',
        b'/' => b'\\',
        b'\\' => b'/',
        b'(' => b')',
        b')' => b'(',
        b'[' => b']',
        b']' => b'[',
        b'{' => b'}',
        b'}' => b'{',
        x => x,
    }
}

/// Right-facing art, one per tier (scout .. dreadnought).
fn art(kind: Kind, tier: usize) -> &'static [&'static str] {
    const HOG: [&[&str]; 5] = [
        &[">"],
        &["=>"],
        &["\\  ", "=#>", "/  "],
        &["\\\\   ", "==##>", "//   "],
        &["\\\\\\     ", "<==###>>", "///     "],
    ];
    const LEECH: [&[&str]; 5] = [
        &["o"],
        &["(o)"],
        &["(oo)="],
        &[".--.  ", "(oOOo)=", "'--'  "],
        &[" .----.  ", "(oOOOOo)==", " '----'  "],
    ];
    const MINER: [&[&str]; 5] = [
        &["v"],
        &["[v]"],
        &["[=v=]"],
        &[" |^| ", "[=V=]", " /|\\ "],
        &["  |^|  ", "[==V==]", " //|\\\\ "],
    ];
    const INTRUDER: [&[&str]; 5] = [
        &["}"],
        &["}>"],
        &["\\  ", "}=>", "/  "],
        &["\\\\  ", "}}=>", "//  "],
        &["\\\\\\   ", "}}}==>", "///   "],
    ];
    const PHANTOM: [&[&str]; 5] = [
        &["?"],
        &["<?>"],
        &["<?=>"],
        &[" .?. ", "<???>", " '?' "],
        &[" .??. ", "<????>", " '??' "],
    ];
    let t = tier.min(4);
    match kind {
        Kind::Hog => HOG[t],
        Kind::Leech => LEECH[t],
        Kind::Miner => MINER[t],
        Kind::Intruder => INTRUDER[t],
        Kind::Phantom => PHANTOM[t],
        Kind::Zombie => &["~x"],
    }
}

pub fn kind_pal(k: Kind) -> u8 {
    match k {
        Kind::Hog => P_HOG,
        Kind::Leech => P_LEECH,
        Kind::Miner => P_MINER,
        Kind::Intruder => P_INTRUDER,
        Kind::Zombie => P_ZOMBIE,
        Kind::Phantom => P_PHANTOM,
    }
}

/// What a ship is eating right now, short.
fn eats(x: &Ship) -> String {
    match x.h.kind {
        Kind::Hog | Kind::Phantom => format!("{:.0}% cpu", x.h.cpu),
        Kind::Leech => bytes(x.h.rss),
        Kind::Miner => rate(x.h.io),
        Kind::Zombie => "dead".into(),
        Kind::Intruder => "net".into(),
    }
}

fn bar(frac: f32, n: usize) -> String {
    let k = (frac.clamp(0.0, 1.0) * n as f32).round() as usize;
    format!("[{}{}]", "#".repeat(k), ".".repeat(n - k))
}

pub fn rate(b: f32) -> String {
    if b >= 1048576.0 {
        format!("{:.1}M/s", b / 1048576.0)
    } else if b >= 1024.0 {
        format!("{:.0}K/s", b / 1024.0)
    } else {
        format!("{b:.0}B/s")
    }
}

fn age(s: f32) -> String {
    let s = s as u32;
    if s >= 86400 {
        format!("{}d{}h", s / 86400, s % 86400 / 3600)
    } else if s >= 3600 {
        format!("{}h{:02}", s / 3600, s % 3600 / 60)
    } else {
        format!("{}m{:02}", s / 60, s % 60)
    }
}

impl Battle {
    /// Fill the overlay for this tick.
    pub fn stamp(&self, buf: &mut [u8], hud: bool) {
        buf.fill(0);
        let v = &self.view;
        let mut cv = Canvas {
            buf,
            cols: v.cols,
            rows: v.rows,
            cw: v.cw,
            ch: v.ch,
            gain: 1.0,
        };
        if self.phase == Phase::Assemble && self.tp < 6.0 {
            return;
        }
        let t = self.t;
        // render between the last two sim ticks: even motion at any frame rate
        let a = self.alpha();
        let at = |px: f32, py: f32, x: f32, y: f32| (px + (x - px) * a, py + (y - py) * a);
        // ---- resource fire: every world a ship feeds on (CPU star, RAM ring, disk moon,
        // network gate) shoots that resource at it in short bursts of bolts; never a solid ray
        for (i, s) in self.ships.iter().enumerate() {
            if !s.live() || !s.scanned {
                continue;
            }
            let hovered = self.hover == Some(Target::Ship(i));
            let to = at(s.px, s.py, s.x, s.y);
            for (k, (from, share, pal)) in self.links(s).into_iter().enumerate() {
                let base = if hovered { 0.95 } else { 0.30 + 0.5 * share };
                let seed = (s.h.pid % 97) as f32 * 0.137 + k as f32 * 0.41;
                bolts(&mut cv, v, from, to, pal, base, share, seed, t);
            }
        }
        // ---- fronts: each threat class holds a zone, marked by a small emblem (no text)
        for (kind, emblem) in [
            (Kind::Hog, "<#>"),
            (Kind::Leech, "(~)"),
            (Kind::Intruder, "}=>"),
            (Kind::Zombie, "x_x"),
            (Kind::Phantom, "[?]"),
        ] {
            if !self.ships.iter().any(|s| s.live() && s.h.kind == kind) {
                continue;
            }
            let (center, _, far) = lane(kind);
            let (hc, hr) = v.home(kind);
            let (x, y) = v.space_at(hc, hr * 4.1 * far, center);
            let x = x.clamp(80.0, (v.hud.0 - 80.0).max(160.0));
            let y = y.clamp(30.0, v.h - 40.0);
            cv.label(x, y, emblem, kind_pal(kind), 0.28 + 0.06 * (t * 0.8).sin());
        }
        // ---- disk moons
        for (i, m) in self.moons.iter().enumerate() {
            // the 3D moon is drawn by the scene; the glyph only marks it when it is tiny
            let big = v.moon_at.get(i).is_some_and(|p| p.3 > v.cw * 0.9);
            if big || v.occluded(m.x, m.y, m.z) {
                continue;
            }
            let used = if m.total > 0 {
                m.used as f32 / m.total as f32
            } else {
                0.0
            };
            let busy = m.io > 1048576.0 && (t * 2.0) as i32 % 2 == 0;
            // a miner cracks the disk: flickering fissure glyph while it eats
            let cracked = m.dmg > 0.08 && (t * 2.0 + m.ang * 7.0).sin() > 1.0 - 2.0 * m.dmg;
            // the moon's glyph fills up with the disk: (.) (o) (O) (@); (x) when cracked
            let g = if cracked {
                "(x)"
            } else if used < 0.25 {
                "(.)"
            } else if used < 0.6 {
                "(o)"
            } else if used < 0.85 {
                "(O)"
            } else {
                "(@)"
            };
            let pal = if used > 0.9 || cracked {
                P_WARN
            } else {
                P_MINER
            };
            cv.label(m.x, m.y, g, pal, if busy { 1.0 } else { 0.7 });
        }
        // ---- firewall arc toward intruders
        for s in self
            .ships
            .iter()
            .filter(|s| s.live() && s.h.kind == Kind::Intruder)
        {
            // the firewall stands at the network gate (the planet if the gate is off screen)
            let (c, r) = if v.on_screen(v.gate) {
                ((v.gate.0, v.gate.1), v.gate.2 * 1.25)
            } else {
                (v.c, v.r * 1.08)
            };
            let a = (s.y - c.1).atan2(s.x - c.0);
            arc(
                &mut cv,
                c,
                a,
                r,
                0.36,
                P_DEF_HI,
                0.5 + 0.3 * (t * 1.5).sin().abs(),
            );
        }
        // ---- shots
        for s in &self.shots {
            let (dx, dy) = (s.vx, s.vy);
            let (x, y) = at(s.px, s.py, s.x, s.y);
            let g = dir_glyph(dx, dy);
            // tracer: a dim tail one cell behind the bolt
            let sp = (dx * dx + dy * dy).sqrt().max(1e-3);
            let back = v.cw.max(v.ch) * 0.9;
            cv.put(x - dx / sp * back, y - dy / sp * back, g, s.pal, 0.35);
            cv.put(x, y, g, s.pal, 0.9);
        }
        // ---- defenders (hidden behind the planet); drawn as 3D hulls by the scene instead
        for d in &self.defs {
            if self.hulls || v.occluded(d.x, d.y, d.z) {
                continue;
            }
            let (dx, dy) = at(d.px, d.py, d.x, d.y);
            let (g, b): (&str, f32) = match d.kind {
                DefKind::Scheduler => (if self.opt == "sortie" { "-o-" } else { "<o>" }, 0.95),
                DefKind::Reclaimer => ("o", 0.8),
                DefKind::Reaper => ("{+}", 1.0),
                DefKind::SwapBarge => ("[==]", 0.75),
                DefKind::Elevator => ("|=|", 0.85),
                DefKind::Firewall => ("#", 0.8),
            };
            cv.label(
                dx,
                dy,
                g,
                if d.kind == DefKind::Reaper {
                    P_DEF_HI
                } else {
                    P_DEF
                },
                b * (1.0 - d.rise * 0.6),
            );
        }
        // ---- enemy ships
        for (i, s) in self.ships.iter().enumerate() {
            let (x, y) = at(s.px, s.py, s.x, s.y);
            if s.scout > 0.0 {
                // deep space: a small dim planet, measured before it launches ships
                let p = (1.0 - s.scout / crate::sim::SCOUT).clamp(0.0, 1.0);
                let pal = kind_pal(s.h.kind);
                if !self.hulls {
                    cv.label(
                        x,
                        y,
                        if p > 0.66 { "(O)" } else { "(o)" },
                        pal,
                        0.2 + 0.35 * p,
                    );
                }
                cv.put(x, y - v.ch * 1.2, b'?', pal, 0.25 + 0.3 * p);
                continue;
            }
            let hovered = self.hover == Some(Target::Ship(i));
            if s.dying > 0.0 {
                let g = if (s.dying * 10.0) as i32 % 2 == 0 {
                    "*X*"
                } else {
                    "x*x"
                };
                cv.label(x, y, g, P_FIRE, s.dying.min(1.0));
                continue;
            }
            let tier = s.tier();
            let mut pal = kind_pal(s.h.kind);
            if pal == P_HOG && (tier >= 3 || s.stagger > 0.0) {
                pal = P_HOG_HI;
            }
            let mut b = 0.75 + 0.06 * tier as f32;
            match s.h.kind {
                Kind::Phantom if (t * 2.0 + s.h.pid as f32).sin() > 0.3 => continue,
                Kind::Intruder if !s.scanned => b = 0.25 + 0.15 * (t * 3.0).sin().abs(),
                _ => {}
            }
            if s.stagger > 0.0 && (t * 8.0) as i32 % 2 == 0 {
                b = 1.0;
            }
            if hovered {
                b = 1.0;
            }
            streak(&mut cv, v, s, (x, y), pal, b, t);
            if !self.hulls {
                cv.sprite(x, y, art(s.h.kind, tier), pal, b, s.face < 0.0);
            }
            if s.warp > 0.0 {
                cv.label(x, y, "-*-", P_DEF_HI, s.warp / 1.2);
            }
            // repeat offenders carry a warning mark instead of a name
            if s.scanned && s.wanted >= 2 {
                let up = (art(s.h.kind, tier).len() as f32 / 2.0 + 0.8) * v.ch;
                cv.put(x, y - up, b'!', P_WARN, 0.85);
            }
        }
        // ---- rockets
        for r in &self.rockets {
            let g = if r.vx.abs() > r.vy.abs() * 1.4 {
                if r.vx > 0.0 { b'>' } else { b'<' }
            } else if r.vy > 0.0 {
                b'v'
            } else {
                b'^'
            };
            for (k, p) in r.trail.iter().enumerate().skip(1) {
                cv.put(
                    p.0,
                    p.1,
                    if k == 1 { b'\'' } else { b'.' },
                    P_FIRE,
                    0.6 - 0.15 * k as f32,
                );
            }
            let (x, y) = at(r.px, r.py, r.x, r.y);
            cv.put(x, y, g, P_DEF_HI, 1.0);
        }
        // ---- sparks
        for s in &self.sparks {
            cv.put(s.x, s.y, s.glyph, s.pal, (s.ttl * 1.6).min(1.0));
        }
        self.deco(&mut cv, hud);
        if hud {
            self.hud(&mut cv);
        }
        if let Some(h) = self.hover {
            self.tooltip(&mut cv, h);
        }
    }

    /// World labels (leader line + two quiet lines), the shot title card, the orrery.
    fn deco(&self, cv: &mut Canvas, hud: bool) {
        let d = &self.deco;
        let v = &self.view;
        // boxes (col, row, w, h in cells) that labels must stay clear of: the panels, then
        // every label already placed
        let mut used: Vec<(i32, i32, i32, i32)> = Vec::new();
        for (k, p) in v.panels.iter().enumerate() {
            if p.2 > 0.0 && v.panel_alpha[k] > 0.2 {
                used.push((
                    (p.0 / v.cw) as i32 - 1,
                    (p.1 / v.ch) as i32 - 1,
                    (p.2 / v.cw) as i32 + 2,
                    (p.3 / v.ch) as i32 + 2,
                ));
            }
        }
        let panels = used.len();
        let sq = std::f32::consts::FRAC_1_SQRT_2;
        // (dx, dy) of the leader: up-right first, then the other three diagonals
        const DIRS: [(f32, f32); 4] = [(1.0, -1.0), (-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        // per label: leader start, direction, length, box column/row, text width
        struct Put {
            x0: f32,
            y0: f32,
            dir: (f32, f32),
            len: f32,
            c: i32,
            r: i32,
        }
        let mut puts: Vec<Option<Put>> = Vec::new();
        for l in &d.labels {
            let w = l.head.len().max(l.sub.len()) as i32 + 2;
            // the monitor this world is on: the label must fit inside it
            let mon = v
                .mons
                .iter()
                .find(|m| l.x >= m.0 && l.x < m.0 + m.2 && l.y >= m.1 && l.y < m.1 + m.3)
                .copied()
                .unwrap_or((0.0, 0.0, v.w, v.h));
            let (mc0, mr0) = ((mon.0 / v.cw) as i32 + 1, (mon.1 / v.ch) as i32 + 1);
            let (mc1, mr1) = (
                ((mon.0 + mon.2) / v.cw) as i32 - 1,
                ((mon.1 + mon.3) / v.ch) as i32 - 1,
            );
            let base = (v.ch * 2.6).max(l.r * 0.25);
            let mut chosen: Option<Put> = None;
            'search: for step in 0..5 {
                let len = base + v.ch * 3.0 * step as f32;
                for dir in DIRS {
                    let (ux, uy) = (dir.0 * sq, dir.1 * sq);
                    let (x0, y0) = (l.x + ux * (l.r + v.cw), l.y + uy * (l.r + v.ch * 0.5));
                    let (x1, y1) = (x0 + ux * len, y0 + uy * len);
                    let (c, r) = ((x1 / v.cw).floor() as i32, (y1 / v.ch).floor() as i32);
                    // the box: shelf + two text rows, to the right or left of the leader end
                    let (bc, br) = (if dir.0 > 0.0 { c } else { c - w }, r - 1);
                    let fits = bc >= mc0 && bc + w <= mc1 && br >= mr0 && br + 3 <= mr1;
                    let clear = !used
                        .iter()
                        .any(|b| bc < b.0 + b.2 && b.0 < bc + w && br < b.1 + b.3 && b.1 < br + 3);
                    if fits && clear {
                        chosen = Some(Put {
                            x0,
                            y0,
                            dir,
                            len,
                            c,
                            r,
                        });
                        break 'search;
                    }
                }
            }
            // nothing fits: the preferred direction, nudged inside the monitor
            let put = chosen.unwrap_or_else(|| {
                let (ux, uy) = (sq, -sq);
                let (x0, y0) = (l.x + ux * (l.r + v.cw), l.y + uy * (l.r + v.ch * 0.5));
                let (x1, y1) = (x0 + ux * base, y0 + uy * base);
                let c = ((x1 / v.cw).floor() as i32).clamp(mc0, (mc1 - w).max(mc0));
                let r = ((y1 / v.ch).floor() as i32).clamp(mr0 + 1, (mr1 - 2).max(mr0 + 1));
                Put {
                    x0,
                    y0,
                    dir: (1.0, -1.0),
                    len: base,
                    c,
                    r,
                }
            });
            let bc = if put.dir.0 > 0.0 { put.c } else { put.c - w };
            used.push((bc, put.r - 1, w, 3));
            // leader, then the shelf under the text
            let (ux, uy) = (put.dir.0 * sq, put.dir.1 * sq);
            let glyph = if put.dir.0 * put.dir.1 < 0.0 {
                b'/'
            } else {
                b'\\'
            };
            for k in 0..(put.len / v.ch) as i32 {
                let f = k as f32 * v.ch;
                cv.put(put.x0 + ux * f, put.y0 + uy * f, glyph, P_HUD_DIM, 0.42);
            }
            for i in 0..w - 1 {
                cv.cell(
                    bc + i + if put.dir.0 > 0.0 { 0 } else { 1 },
                    put.r + 1,
                    b'-',
                    P_HUD_DIM,
                    0.35,
                );
            }
            puts.push(Some(put));
        }
        // text after every leader, so no leader line ever cuts through a label
        for (l, p) in d.labels.iter().zip(&puts) {
            let Some(p) = p else { continue };
            for (row, txt, pal, b) in [
                (p.r - 1, &l.head, l.pal, 0.95),
                (p.r, &l.sub, P_HUD_DIM, 0.75),
            ] {
                let start = if p.dir.0 > 0.0 {
                    p.c + 1
                } else {
                    p.c - 1 - txt.len() as i32
                };
                cv.text(start, row, txt, pal, b, true);
            }
        }
        let _ = panels;
        if let Some((txt, a)) = &d.title
            && *a > 0.02
        {
            let (x, y) = d.title_at;
            let w = txt.len() + 6;
            let c = (x / v.cw).floor() as i32 - w as i32 / 2;
            let r = (y / v.ch).floor() as i32;
            let rule: String = "-".repeat(w);
            cv.text(c, r - 1, &rule, P_HUD_DIM, 0.35 * a, false);
            cv.text(c, r, &format!("<>  {txt}"), P_HUD, 0.9 * a, true);
            cv.text(c, r + 1, &rule, P_HUD_DIM, 0.35 * a, false);
        }
        if hud && !d.orrery.is_empty() {
            self.system_map(cv);
        }
    }

    /// Top-left system map: a framed, transparent top-down view of the real system.
    /// Orbits and belt, star, planet, moons, gate, every ship as a dot in its kind's
    /// colour, the camera with its field-of-view cone, a legend and what is being filmed.
    fn system_map(&self, cv: &mut Canvas) {
        use std::f32::consts::{PI, TAU};
        let d = &self.deco;
        let v = &self.view;
        let c0 = (v.panels[0].0 / v.cw).round() as i32;
        let r0 = (v.panels[0].1 / v.ch).round() as i32;
        let w = ((v.panels[0].2 / v.cw).round() as i32).clamp(24, 60);
        if v.panels[0].2 <= 0.0 || v.panel_alpha[0] < 0.02 {
            return;
        }
        cv.gain = v.panel_alpha[0];
        let dim = 0.4;
        // smoked glass: the scene shows through the panel, dimmed, so the map reads
        for r in 0..MAP_H {
            for c in 0..w {
                cv.dim(c0 + c, r0 + r);
            }
        }
        // frame: corners, a title notch and the caption in the bottom edge
        let edge = |cv: &mut Canvas, r: i32, ch: u8| {
            for i in 1..w - 1 {
                cv.cell(c0 + i, r, ch, P_HUD_DIM, dim * 0.7);
            }
        };
        edge(cv, r0, b'-');
        edge(cv, r0 + MAP_H - 1, b'-');
        for r in 1..MAP_H - 1 {
            cv.cell(c0, r0 + r, b'|', P_HUD_DIM, dim * 0.6);
            cv.cell(c0 + w - 1, r0 + r, b'|', P_HUD_DIM, dim * 0.6);
        }
        for (dc, dr) in [(0, 0), (w - 1, 0), (0, MAP_H - 1), (w - 1, MAP_H - 1)] {
            cv.cell(c0 + dc, r0 + dr, b'+', P_HUD, 0.8);
        }
        cv.text(c0 + 2, r0, " SYSTEM MAP ", P_HUD, 0.9, true);
        let cap = format!(" {} ", trim(&d.orrery_caption, (w - 6) as usize));
        cv.text(
            c0 + w - 2 - cap.len() as i32,
            r0 + MAP_H - 1,
            &cap,
            P_DEF_HI,
            0.75,
            true,
        );
        // map area: left part of the panel; cells are taller than wide, so x is stretched
        let lw = 10; // legend column width
        let (mw, mh) = (w - 2 - lw, MAP_H - 2);
        let (mc, mr) = (c0 + 1 + mw / 2, r0 + 1 + mh / 2);
        let ry = (mh / 2) as f32 - 0.3;
        let rx = (ry * v.ch / v.cw).min((mw / 2) as f32 - 0.5);
        let at = |x: f32, z: f32| (mc + (x * rx).round() as i32, mr + (z * ry).round() as i32);
        let inside = |(c, r): (i32, i32)| c > c0 && c < c0 + 1 + mw && r > r0 && r < r0 + MAP_H - 1;
        // orbits and belt edges
        for &(rr, g) in &d.orrery_rings {
            let n = (rr * 64.0) as i32 + 12;
            for k in 0..n {
                let a = k as f32 / n as f32 * TAU;
                let p = at(a.cos() * rr, a.sin() * rr);
                // orbits read as lines, the belt as scattered rock
                if inside(p) && (g != b':' || k % 4 == 0) {
                    cv.cell(p.0, p.1, g, P_HUD_DIM, if g == b':' { 0.22 } else { 0.5 });
                }
            }
        }
        // camera field of view: two dotted edges from the eye
        if let Some((x, z, hd)) = d.orrery_cam {
            let half = 0.55;
            for side in [-1.0f32, 1.0] {
                let a = hd + side * half;
                for k in 1..7 {
                    let f = k as f32 * 0.06;
                    let p = at(x + a.cos() * f, z + a.sin() * f);
                    if inside(p) {
                        cv.cell(p.0, p.1, b'.', P_DEF_HI, 0.45 - 0.05 * k as f32);
                    }
                }
            }
        }
        for &(x, z, g, p) in &d.orrery {
            let q = at(x, z);
            if inside(q) {
                cv.cell(q.0, q.1, g, p, if g == b'\'' { 0.85 } else { 1.0 });
            }
        }
        if let Some((x, z)) = d.orrery_focus {
            let q = at(x, z);
            if inside((q.0 - 1, q.1)) && inside((q.0 + 1, q.1)) {
                cv.cell(q.0 - 1, q.1, b'[', P_HUD, 0.9);
                cv.cell(q.0 + 1, q.1, b']', P_HUD, 0.9);
            }
        }
        if let Some((x, z, hd)) = d.orrery_cam {
            let q = at(x, z);
            let g = match (((hd + PI) / (PI / 2.0)).round() as i32).rem_euclid(4) {
                0 => b'<',
                1 => b'^',
                2 => b'>',
                _ => b'v',
            };
            if inside(q) {
                cv.cell(q.0, q.1, g, P_DEF_HI, 1.0);
            }
        }
        // legend: what each mark is
        let lc = c0 + w - 1 - lw;
        let live = self.ships.iter().filter(|s| s.live()).count();
        let rows: [(u8, String, u8); 6] = [
            (b'*', "CPU".into(), P_WARN),
            (b'O', "RAM".into(), P_DEF_HI),
            (b'.', "DISK".into(), P_MINER),
            (b'@', "NET".into(), P_INTRUDER),
            (b'\'', format!("SHIPS {live}"), P_HOG),
            (b'v', "CAMERA".into(), P_DEF_HI),
        ];
        for (k, (g, txt, pal)) in rows.iter().enumerate() {
            let r = r0 + 2 + k as i32;
            if r >= r0 + MAP_H - 1 {
                break;
            }
            cv.cell(lc, r, *g, *pal, 1.0);
            cv.text(lc + 2, r, txt, P_HUD_DIM, 0.7, false);
        }
        cv.gain = 1.0;
    }

    /// Status: a few quiet lines like a ship console; full telemetry while hovered.
    fn hud(&self, cv: &mut Canvas) {
        let v = &self.view;
        let over = self.ptr.is_some_and(|(x, y)| {
            x >= v.hud.0 - 20.0 && x <= v.hud.0 + v.hud.2 && y >= v.hud.1 && y <= v.hud.1 + v.hud.3
        });
        if over || self.console_full {
            self.hud_full(cv);
        } else {
            self.console(cv);
        }
        cv.gain = 1.0;
    }

    fn console(&self, cv: &mut Canvas) {
        let v = &self.view;
        let c = (v.hud.0 / v.cw).round() as i32;
        let r = (v.hud.1 / v.ch).round() as i32;
        let w = (v.hud.2 / v.cw).round() as usize;
        cv.gain = v.panel_alpha[1];
        let head = if self.phase == Phase::War {
            let d = self.t - self.war.t0;
            format!(
                "WAR #{}  T+{:02}:{:02}",
                self.war.n,
                (d / 60.0) as u32,
                (d % 60.0) as u32
            )
        } else {
            self.phase.name().to_uppercase()
        };
        let hot = self.pressure >= 0.5;
        let top = self
            .ships
            .iter()
            .filter(|x| x.live())
            .max_by(|a, b| a.h.power.total_cmp(&b.h.power).then(b.h.pid.cmp(&a.h.pid)));
        let (threat, tpal) = match top {
            Some(x) => (
                format!(
                    "^ {}  {}",
                    if x.scanned {
                        trim(&x.h.name, 14)
                    } else {
                        "??????".into()
                    },
                    eats(x)
                ),
                kind_pal(x.h.kind),
            ),
            None => ("  all quiet out there".into(), P_HUD_DIM),
        };
        let last = self
            .log
            .back()
            .map(|l| format!("> {}", l.get(7..).unwrap_or(l)))
            .unwrap_or_default();
        let lines = [
            (format!("OS.WAR . {head}"), P_HUD, 0.7),
            (
                format!(
                    "integrity {} {:3.0}%  {}",
                    bar(self.integrity, 10),
                    self.integrity * 100.0,
                    self.cause
                ),
                if hot { P_WARN } else { P_HUD_DIM },
                if hot { 0.85 } else { 0.6 },
            ),
            (threat, tpal, 0.6),
            (last, P_HUD_DIM, 0.45),
        ];
        for (i, (t, pal, b)) in lines.iter().enumerate() {
            for k in 0..w as i32 {
                cv.glass(c + k, r + i as i32);
            }
            cv.text(c, r + i as i32, &trim(t, w), *pal, *b, false);
        }
    }

    fn hud_full(&self, cv: &mut Canvas) {
        let v = &self.view;
        let s = &self.snap;
        let c = (v.hud.0 / v.cw).round() as i32;
        let mut r = (v.hud.1 / v.ch).round() as i32;
        let w = (v.hud.2 / v.cw).round() as usize;
        // never past the bottom of the panel's slot (small monitors cut the list short)
        let r_end = ((v.hud.1 + v.hud.3) / v.ch).round() as i32;
        cv.gain = v.panel_alpha[1];
        let mut line = |cv: &mut Canvas, txt: &str, pal: u8, b: f32| {
            // transparent: the scene stays visible behind the status text
            if r < r_end {
                let t: String = txt.chars().take(w).collect();
                for k in 0..w as i32 {
                    cv.glass(c + k, r);
                }
                cv.text(c, r, &t, pal, b, false);
            }
            r += 1;
        };
        let gb = |x: u64| bytes(x);
        line(
            cv,
            &format!("== OS.WAR ==  {}", self.phase.name().to_uppercase()),
            P_HUD,
            0.95,
        );
        let hot = self.pressure >= 0.5;
        line(
            cv,
            &format!(
                "PRS {} {:.2} from {}",
                bar(self.pressure, 10),
                self.pressure,
                self.cause
            ),
            if hot { P_WARN } else { P_HUD },
            if hot { 0.95 } else { 0.8 },
        );
        line(
            cv,
            &format!(
                "CPU {} {:3.0}% ld {:.1}",
                bar(s.cpu, 10),
                s.cpu * 100.0,
                s.load1
            ),
            P_HUD,
            0.85,
        );
        for chunk in s.cores.chunks(w.saturating_sub(4).max(1)) {
            let row: String = chunk
                .iter()
                .map(|c| RAMP[1 + ((c * 8.0).round() as usize).min(8)] as char)
                .collect();
            line(cv, &format!("    {row}"), P_HOG, 0.8);
        }
        line(
            cv,
            &format!(
                "RAM {} {}/{}",
                bar(self.ring[0], 10),
                gb(s.mem_used),
                gb(s.mem_total)
            ),
            P_HUD,
            0.85,
        );
        if s.swap_total > 0 {
            line(
                cv,
                &format!(
                    "SWP {} {}/{}",
                    bar(self.ring[2].max(0.0), 10),
                    gb(s.swap_used),
                    gb(s.swap_total)
                ),
                P_HUD,
                0.8,
            );
        }
        let spark: String = self
            .net_hist
            .iter()
            .map(|a| RAMP[1 + ((a * 8.0).round() as usize).min(8)] as char)
            .collect();
        line(
            cv,
            &format!("NET v{} ^{}", rate(s.net_rx), rate(s.net_tx)),
            P_HUD,
            0.8,
        );
        line(cv, &format!("    {spark}"), P_DEF, 0.7);
        for m in s.mounts.iter().take(3) {
            let u = if m.total > 0 {
                m.used as f32 / m.total as f32
            } else {
                0.0
            };
            line(
                cv,
                &format!(
                    "DSK {} {:3.0}% {}",
                    bar(u, 8),
                    u * 100.0,
                    short_path(&m.path)
                ),
                P_HUD,
                0.75,
            );
        }
        let hostile = self.ships.iter().filter(|x| x.live()).count();
        line(
            cv,
            &format!(
                "PROC {}  ZOMBIE {}  HOSTILE {}",
                s.nprocs, s.zombies, hostile
            ),
            P_HUD,
            0.75,
        );
        line(cv, "", P_HUD, 0.0);
        line(cv, "-- THREATS --", P_HUD_DIM, 0.7);
        let mut top: Vec<&Ship> = self.ships.iter().filter(|x| x.live()).collect();
        top.sort_by(|a, b| b.h.power.total_cmp(&a.h.power).then(a.h.pid.cmp(&b.h.pid)));
        for x in top.iter().take(6) {
            let what = eats(x);
            let name = if x.scanned {
                trim(&x.h.name, 12)
            } else {
                "??????".into()
            };
            let tn = &TIER_NAMES[x.tier()][..3];
            line(
                cv,
                &format!(
                    "{:<6}{tn} {:<12} {what}",
                    &x.h.kind.label()[..x.h.kind.label().len().min(5)],
                    name
                ),
                kind_pal(x.h.kind),
                0.85,
            );
        }
        line(cv, "", P_HUD, 0.0);
        line(cv, "-- WAR LOG --", P_HUD_DIM, 0.7);
        for l in &self.log {
            line(cv, l, P_HUD_DIM, 0.75);
        }
        line(cv, "", P_HUD, 0.0);
        line(
            cv,
            &format!("observer (self) {:.1}% {}", s.self_cpu, gb(s.self_rss)),
            P_DEF,
            0.55,
        );
        line(cv, "", P_HUD, 0.0);
        // colour key: a ship has the colour of the resource it eats
        for row in [
            [
                ("HOG=cpu", P_HOG),
                ("LEECH=ram", P_LEECH),
                ("MINER=disk", P_MINER),
            ],
            [
                ("INTRUDER=net", P_INTRUDER),
                ("ZOMBIE=dead", P_ZOMBIE),
                ("PHANTOM=stuck", P_PHANTOM),
            ],
        ] {
            let mut x = c;
            for (txt, pal) in row {
                cv.text(x, r, txt, pal, 0.8, false);
                x += txt.len() as i32 + 2;
            }
            r += 1;
        }
        cv.text(
            c,
            r,
            &format!("{:<w$}", "defenders <o> {+} o [==] |=| = your OS"),
            P_DEF,
            0.7,
            true,
        );
    }

    fn tooltip(&self, cv: &mut Canvas, h: Target) {
        let s = &self.snap;
        let (title, tag, lines): (String, String, Vec<String>) = match h {
            Target::Ship(i) => {
                let x = &self.ships[i];
                let tag = format!("{} {}", x.h.kind.label(), TIER_NAMES[x.tier()]);
                let n = self.snap.cores.len().max(1) as f32;
                let drains = match x.h.kind {
                    Kind::Hog | Kind::Phantom => format!(
                        "eats CPU: {:.0}% of a core = {:.1}% of all {} cores (core {})",
                        x.h.cpu,
                        x.h.cpu / n,
                        n as u32,
                        x.h.core
                    ),
                    Kind::Leech => format!(
                        "eats RAM: {} = {:.1}% of memory",
                        bytes(x.h.rss),
                        x.h.rss as f32 / self.snap.mem_total.max(1) as f32 * 100.0
                    ),
                    Kind::Miner => format!("eats DISK: {} of reads+writes", rate(x.h.io)),
                    Kind::Intruder => format!("NETWORK: {}", x.h.remote),
                    Kind::Zombie => "dead process its parent never reaped (no CPU/RAM)".into(),
                };
                let mut l = vec![
                    drains,
                    format!(
                        "cpu {:.0}%  ram {} ({}{}/m)  io {}",
                        x.h.cpu,
                        bytes(x.h.rss),
                        if x.h.rss_rate >= 0.0 { "+" } else { "-" },
                        bytes((x.h.rss_rate.abs() * 60.0) as u64),
                        rate(x.h.io)
                    ),
                    format!(
                        "user {}  thr {}  age {}{}",
                        x.h.user,
                        x.h.threads,
                        age(x.h.age),
                        if x.wanted >= 2 {
                            format!("  WANTED x{}", x.wanted)
                        } else {
                            String::new()
                        }
                    ),
                ];
                if !x.h.remote.is_empty() {
                    l.push(format!("net {}", x.h.remote));
                }
                l.push(format!(
                    "shield {:.0}%  power {:.1}% of machine",
                    x.shield * 100.0,
                    x.h.power * 100.0
                ));
                let pid = if x.h.pid == 0 {
                    "?".into()
                } else {
                    x.h.pid.to_string()
                };
                (format!("{} [{pid}]", trim(&x.h.name, 18)), tag, l)
            }
            Target::Def(i) => {
                let d = &self.defs[i];
                (
                    d.kind.name().to_uppercase(),
                    "DEFENDER".into(),
                    vec![d.kind.about().into()],
                )
            }
            Target::Moon(i) => {
                let m = &self.moons[i];
                let u = if m.total > 0 {
                    m.used as f32 / m.total as f32
                } else {
                    0.0
                };
                (
                    format!("DISK {}", trim(&m.path, 20)),
                    "MOON".into(),
                    vec![
                        format!(
                            "used {} / {} ({:.0}%)",
                            bytes(m.used),
                            bytes(m.total),
                            u * 100.0
                        ),
                        format!(
                            "free {}  io {}",
                            bytes(m.total.saturating_sub(m.used)),
                            rate(m.io)
                        ),
                    ],
                )
            }
            Target::Core(k) => {
                let n = s.cores.len().max(1);
                let mine: Vec<String> = s
                    .cores
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i * SECTORS / n == k || (n < SECTORS && k * n / SECTORS == *i))
                    .map(|(i, c)| format!("c{i} {:.0}%", c * 100.0))
                    .collect();
                (
                    format!("CORE sector {k}"),
                    "CPU".into(),
                    vec![
                        mine.join("  "),
                        format!(
                            "total {:.0}%  load {:.2}  psi {:.1}",
                            s.cpu * 100.0,
                            s.load1,
                            s.psi_cpu
                        ),
                    ],
                )
            }
            Target::Ring => {
                let mut l = vec![
                    format!(
                        "used {} / {} ({:.0}%)",
                        bytes(s.mem_used),
                        bytes(s.mem_total),
                        self.ring[0] * 100.0
                    ),
                    format!(
                        "cache {}  free {}",
                        bytes(s.mem_cache),
                        bytes(s.mem_total.saturating_sub(s.mem_used))
                    ),
                ];
                if s.swap_total > 0 {
                    l.push(format!(
                        "swap {} / {}  io {:.0} pg/s",
                        bytes(s.swap_used),
                        bytes(s.swap_total),
                        s.swap_io
                    ));
                }
                ("RAM RING".into(), "MEMORY".into(), l)
            }
        };
        let inner = lines
            .iter()
            .map(|l| l.len())
            .chain([title.len() + tag.len() + 6])
            .max()
            .unwrap_or(10)
            .min(56);
        let w = inner + 4;
        let hgt = lines.len() as i32 + 2;
        let v = &self.view;
        let (px, py) = self.hover_at;
        let mut c = (px / v.cw) as i32 + 2;
        let mut r = (py / v.ch) as i32 + 1;
        if c + w as i32 > v.cols as i32 {
            c = (px / v.cw) as i32 - w as i32 - 1;
        }
        if r + hgt > v.rows as i32 {
            r = (py / v.ch) as i32 - hgt - 1;
        }
        let dashes = w.saturating_sub(title.len() + tag.len() + 6);
        let top = format!("+- {title} {} {tag} +", "-".repeat(dashes));
        cv.text(c, r, &top, P_HUD, 1.0, true);
        for (k, l) in lines.iter().enumerate() {
            let body = format!("| {:<inner$} |", trim(l, inner));
            cv.text(c, r + 1 + k as i32, &body, P_HUD, 0.9, true);
        }
        cv.text(
            c,
            r + hgt - 1,
            &format!("+{}+", "-".repeat(w - 2)),
            P_HUD,
            1.0,
            true,
        );
    }

    /// The 5x40 block the shader draws: the end-of-war report only.
    pub fn caption(&self) -> [String; 5] {
        let fit = |s: String| -> String { s.chars().take(40).collect() };
        if matches!(self.phase, Phase::Victory | Phase::Defeat) && !self.war.report.is_empty() {
            let r = &self.war.report;
            return [0, 1, 2, 3, 4].map(|i| fit(r.get(i).cloned().unwrap_or_default()));
        }
        // otherwise empty: the corner console carries the live status (lite, more space)
        Default::default()
    }
}

fn arc(cv: &mut Canvas, c: (f32, f32), ang: f32, r: f32, span: f32, pal: u8, bright: f32) {
    for i in -2i32..=2 {
        let a = ang + i as f32 * span * 0.5;
        let (ca, sa) = (a.cos(), a.sin());
        let ch = if ca > 0.72 {
            b')'
        } else if ca < -0.72 {
            b'('
        } else if sa.abs() > 0.72 {
            b'-'
        } else if ca * sa < 0.0 {
            b'/'
        } else {
            b'\\'
        };
        cv.put(
            c.0 + ca * r,
            c.1 + sa * r,
            ch,
            pal,
            bright * (1.0 - 0.22 * i.abs() as f32),
        );
    }
}

pub fn short_path(p: &str) -> String {
    if p.len() <= 10 {
        p.to_string()
    } else {
        format!("..{}", &p[p.len() - 8..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::Brain;
    use crate::feed::{Hostile, MountInfo, Snapshot};

    #[test]
    fn stamp_stays_in_bounds_and_shows_tooltip() {
        let mut b = Battle::new(1, Brain::default());
        let h = |pid: u32, kind| Hostile {
            pid,
            start: 1,
            name: "a-very-long-process-name-indeed".into(),
            user: "u".into(),
            kind,
            power: 0.3,
            cpu: 99.0,
            rss: 3 << 30,
            rss_rate: 1e6,
            io: 9e6,
            threads: 3,
            age: 99999.0,
            remote: "-> 45.1.1.1:7777".into(),
            core: 0,
        };
        let s = Snapshot {
            ncores: 2,
            cores: vec![0.5, 1.0],
            cpu: 0.75,
            mem_total: 8 << 30,
            mem_used: 6 << 30,
            swap_total: 1 << 30,
            mounts: vec![MountInfo {
                path: "/media/someone/very-long-mount".into(),
                total: 1 << 40,
                used: 1 << 39,
                io: 5e6,
            }],
            hostiles: vec![
                h(1, Kind::Hog),
                h(2, Kind::Intruder),
                h(3, Kind::Leech),
                h(4, Kind::Phantom),
            ],
            pids: vec![1, 2, 3, 4],
            ..Default::default()
        };
        for _ in 0..400 {
            if b.ticks.is_multiple_of(30) {
                b.feed(s.clone());
            }
            b.tick();
        }
        let mut buf = vec![0u8; b.view.cols * b.view.rows * 4];
        // tooltip on a ship near the bottom-right corner must clamp inside the grid
        b.ships[0].x = b.view.w - 5.0;
        b.ships[0].y = b.view.h - 5.0;
        b.hover_at = (b.view.w - 5.0, b.view.h - 5.0);
        b.set_hover(Some(b.hover_at));
        assert_eq!(b.hover, Some(Target::Ship(0)));
        b.stamp(&mut buf, true);
        let text: String = buf
            .chunks(4)
            .map(|p| if p[0] > 0 { (p[0] + 32) as char } else { ' ' })
            .collect();
        assert!(text.contains("HOG"), "tooltip missing");
        assert!(text.contains("OS.WAR"), "hud missing");
        for c in b.caption() {
            assert!(c.len() <= 40);
        }
        for t in [
            Target::Ring,
            Target::Core(3),
            Target::Moon(0),
            Target::Def(0),
        ] {
            b.hover = Some(t);
            b.stamp(&mut buf, true);
        }
    }
}
