//! Where the floating panels (system map, status console, war report) sit.
//!
//! Each panel may stand in one of the four corners of any monitor's work area. Twice a
//! second the placer scores every corner by how much of the action it would cover (worlds
//! and their labels, ships, the title card) and moves a panel only when another corner is
//! clearly better and the panel has been still for a while. A move fades the panel out,
//! jumps, and fades it in, so it never slides across the picture.
//!
//! Pure geometry, no GL and no clock: `update` is driven with `dt`, so it is testable.

/// x, y, w, h in canvas px.
pub type R = (f32, f32, f32, f32);

#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Circle { x: f32, y: f32, r: f32 },
    Rect(R),
}

/// Something a panel should stay off, with how much it matters.
#[derive(Clone, Copy, Debug)]
pub struct Obstacle {
    pub shape: Shape,
    pub wt: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    Map = 0,
    Console = 1,
    Report = 2,
}
pub const PANELS: [Panel; 3] = [Panel::Map, Panel::Console, Panel::Report];

/// What a panel needs this frame.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// px
    pub size: (f32, f32),
    /// An inactive panel (an empty war report) takes no space and is not drawn.
    pub active: bool,
}

/// The monitors the panels may use.
#[derive(Clone, Debug)]
pub struct Area {
    /// work areas (no top bar or dock), canvas-relative
    pub works: Vec<R>,
    pub primary: usize,
    pub margin: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Slot {
    mon: usize,
    /// 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right
    corner: u8,
}

impl Area {
    /// Left margin of monitor `i`: the primary keeps clear of the desktop-icon column.
    fn left(&self, i: usize) -> f32 {
        let w = self.works[i];
        if i == self.primary {
            (w.2 * 0.08).max(self.margin)
        } else {
            self.margin
        }
    }

    fn rect(&self, s: Slot, size: (f32, f32)) -> R {
        let w = self.works[s.mon];
        let (pw, ph) = (
            size.0.min(w.2 - 2.0 * self.margin),
            size.1.min(w.3 - 2.0 * self.margin),
        );
        let (l, m) = (self.left(s.mon), self.margin);
        let x = if s.corner & 1 == 0 {
            w.0 + l
        } else {
            w.0 + w.2 - pw - m
        };
        let y = if s.corner & 2 == 0 {
            w.1 + m
        } else {
            w.1 + w.3 - ph - m
        };
        (x, y, pw, ph)
    }

    /// Does a panel of this size fit a monitor without taking most of it?
    fn fits(&self, mon: usize, size: (f32, f32)) -> bool {
        let w = self.works[mon];
        size.0 <= w.2 * 0.5 && size.1 <= w.3 * 0.92
    }

    /// Every slot a panel could stand in.
    fn slots(&self, size: (f32, f32)) -> Vec<Slot> {
        let mut v: Vec<Slot> = (0..self.works.len())
            .filter(|&m| self.fits(m, size))
            .flat_map(|mon| (0..4).map(move |corner| Slot { mon, corner }))
            .collect();
        if v.is_empty() {
            v.push(Slot {
                mon: self.primary,
                corner: 0,
            });
        }
        v
    }

    /// The default corner of each panel: map top-left of the left-most monitor, console
    /// top-right and report bottom-left of the right-most.
    fn home(&self, p: Panel) -> Slot {
        let by_x = |f: fn(f32, f32) -> bool| {
            (0..self.works.len())
                .reduce(|a, b| {
                    if f(self.works[b].0, self.works[a].0) {
                        b
                    } else {
                        a
                    }
                })
                .unwrap_or(0)
        };
        match p {
            Panel::Map => Slot {
                mon: by_x(|b, a| b < a),
                corner: 0,
            },
            Panel::Console => Slot {
                mon: by_x(|b, a| b > a),
                corner: 1,
            },
            Panel::Report => Slot {
                mon: by_x(|b, a| b > a),
                corner: 2,
            },
        }
    }
}

fn overlap(a: R, b: R) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// How much of `r` the obstacles cover, weighted (about 0 = free, 1+ = buried).
fn cost(r: R, obs: &[Obstacle]) -> f32 {
    const NX: usize = 8;
    const NY: usize = 6;
    let pad = 10.0;
    let r = (r.0 - pad, r.1 - pad, r.2 + 2.0 * pad, r.3 + 2.0 * pad);
    let mut total = 0.0;
    for o in obs {
        let mut hit = 0;
        for j in 0..NY {
            for i in 0..NX {
                let x = r.0 + (i as f32 + 0.5) / NX as f32 * r.2;
                let y = r.1 + (j as f32 + 0.5) / NY as f32 * r.3;
                let inside = match o.shape {
                    Shape::Circle {
                        x: cx,
                        y: cy,
                        r: cr,
                    } => (x - cx).hypot(y - cy) < cr,
                    Shape::Rect(b) => x > b.0 && x < b.0 + b.2 && y > b.1 && y < b.1 + b.3,
                };
                hit += inside as usize;
            }
        }
        total += o.wt * hit as f32 / (NX * NY) as f32;
    }
    total
}

#[derive(Clone, Copy, Debug)]
struct State {
    slot: Slot,
    want: Option<Slot>,
    alpha: f32,
    /// seconds the panel has stood in this slot
    dwell: f32,
    /// how long (s) a clearly better corner has existed without a break
    bad: f32,
}

pub struct Placer {
    st: [Option<State>; 3],
    since_plan: f32,
}

/// Seconds a panel stays put at least, unless it is badly covered.
const DWELL: f32 = 7.0;
/// Seconds a better corner must stay better before the panel moves (a world gliding past
/// the panel for a moment is not a reason to hop).
const PERSIST: f32 = 1.5;
/// Fade speed (alpha per second) out and in.
const FADE_OUT: f32 = 4.0;
const FADE_IN: f32 = 3.0;

impl Default for Placer {
    fn default() -> Self {
        Self::new()
    }
}

impl Placer {
    pub fn new() -> Placer {
        Placer {
            st: [None; 3],
            since_plan: 9.0,
        }
    }

    /// Advance by `dt` and return each panel's rectangle and opacity.
    pub fn update(
        &mut self,
        dt: f32,
        area: &Area,
        specs: &[Spec; 3],
        obs: &[Obstacle],
    ) -> [(R, f32); 3] {
        self.since_plan += dt;
        let replan = self.since_plan >= 0.5;
        if replan {
            self.since_plan = 0.0;
            self.plan(area, specs, obs);
        }
        let mut out = [((0.0, 0.0, 0.0, 0.0), 0.0); 3];
        for (i, p) in PANELS.iter().enumerate() {
            let Some(st) = self.st[i].as_mut() else {
                continue;
            };
            st.dwell += dt;
            if st.want.is_some() {
                st.alpha -= FADE_OUT * dt;
                if st.alpha <= 0.0 {
                    st.slot = st.want.take().unwrap_or(st.slot);
                    st.alpha = 0.0;
                    st.dwell = 0.0;
                }
            } else {
                st.alpha = (st.alpha + FADE_IN * dt).min(1.0);
            }
            if specs[i].active && st.slot.mon < area.works.len() {
                out[i] = (area.rect(st.slot, specs[*p as usize].size), st.alpha);
            }
        }
        out
    }

    fn plan(&mut self, area: &Area, specs: &[Spec; 3], obs: &[Obstacle]) {
        let mut taken: Vec<R> = Vec::new();
        for (i, p) in PANELS.iter().enumerate() {
            let spec = specs[i];
            if !spec.active {
                continue;
            }
            let slots = area.slots(spec.size);
            let home = area.home(*p);
            // slot preferences: the home corner, then top over bottom
            let pref = |s: Slot| {
                (if s == home { 0.0 } else { 0.05 }) + if s.corner & 2 != 0 { 0.03 } else { 0.0 }
            };
            let free = |s: Slot, taken: &[R]| {
                let r = area.rect(s, spec.size);
                !taken.iter().any(|t| overlap(*t, r))
            };
            let score = |s: Slot| cost(area.rect(s, spec.size), obs) + pref(s);
            let best = slots
                .iter()
                .copied()
                .filter(|s| free(*s, &taken))
                .min_by(|a, b| score(*a).total_cmp(&score(*b)))
                .or_else(|| slots.first().copied());
            let Some(best) = best else {
                continue;
            };
            match self.st[i].as_mut() {
                None => {
                    self.st[i] = Some(State {
                        slot: best,
                        want: None,
                        alpha: 0.0,
                        dwell: 0.0,
                        bad: 0.0,
                    });
                }
                Some(st) => {
                    // a slot that stopped existing (monitor unplugged, panel grew) is left now
                    let valid = slots.contains(&st.slot) && free(st.slot, &taken);
                    let here = score(st.slot);
                    let buried = here > 0.6;
                    let better = score(best) + 0.12 < here * 0.85;
                    let allowed = st.dwell >= DWELL || (buried && st.dwell >= 2.0);
                    let moving = st.want.is_none() && best != st.slot;
                    if moving && valid && better && allowed {
                        st.bad += 0.5;
                    } else {
                        st.bad = 0.0;
                    }
                    if moving && !valid {
                        // its corner stopped existing (monitor change, panel grew): leave now
                        st.slot = best;
                        st.dwell = 0.0;
                    } else if st.bad >= PERSIST {
                        st.want = Some(best);
                        st.bad = 0.0;
                    } else if st.want.is_some() && st.want != Some(best) && !valid {
                        st.want = Some(best);
                    }
                }
            }
            if let Some(st) = self.st[i] {
                // while a panel is fading out, the corner it is leaving still counts as taken
                // (it is still drawn there); the one it fades into is reserved
                taken.push(area.rect(st.want.unwrap_or(st.slot), spec.size));
                if st.want.is_some() {
                    taken.push(area.rect(st.slot, spec.size));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECS: [Spec; 3] = [
        Spec {
            size: (400.0, 270.0),
            active: true,
        },
        Spec {
            size: (400.0, 612.0),
            active: true,
        },
        Spec {
            size: (400.0, 90.0),
            active: true,
        },
    ];

    fn one() -> Area {
        Area {
            works: vec![(0.0, 32.0, 1920.0, 1048.0)],
            primary: 0,
            margin: 24.0,
        }
    }
    fn two() -> Area {
        Area {
            works: vec![(0.0, 32.0, 1920.0, 1048.0), (1920.0, 0.0, 1920.0, 1080.0)],
            primary: 0,
            margin: 24.0,
        }
    }
    fn settle(
        p: &mut Placer,
        a: &Area,
        specs: &[Spec; 3],
        obs: &[Obstacle],
        secs: f32,
    ) -> [(R, f32); 3] {
        let mut out = [((0.0, 0.0, 0.0, 0.0), 0.0); 3];
        for _ in 0..(secs * 30.0) as usize {
            out = p.update(1.0 / 30.0, a, specs, obs);
        }
        out
    }
    fn circle(x: f32, y: f32, r: f32) -> Obstacle {
        Obstacle {
            shape: Shape::Circle { x, y, r },
            wt: 1.0,
        }
    }
    fn inside(r: R, w: R) -> bool {
        r.0 >= w.0 && r.1 >= w.1 && r.0 + r.2 <= w.0 + w.2 && r.1 + r.3 <= w.1 + w.3
    }

    #[test]
    fn empty_picture_puts_panels_at_home_clear_of_each_other_and_the_icons() {
        let a = one();
        let mut p = Placer::new();
        let out = settle(&mut p, &a, &SPECS, &[], 3.0);
        for (r, alpha) in out {
            assert!(alpha > 0.99);
            assert!(inside(r, a.works[0]));
        }
        // map top-left (right of the icon column), console top-right, report bottom-left
        assert!(out[0].0.0 >= 1920.0 * 0.08 - 0.01 && out[0].0.1 < 100.0);
        assert!(out[1].0.0 > 1000.0 && out[1].0.1 < 100.0);
        assert!(out[2].0.1 > 800.0);
        for i in 0..3 {
            for j in i + 1..3 {
                assert!(!overlap(out[i].0, out[j].0), "{i} overlaps {j}");
            }
        }
    }

    #[test]
    fn covered_panel_moves_to_a_free_corner_with_a_fade_and_never_before_its_dwell() {
        let a = one();
        let mut p = Placer::new();
        settle(&mut p, &a, &SPECS, &[], 2.0);
        let planet = [circle(300.0, 200.0, 250.0)]; // sits on the map's corner
        let mut min_alpha: f32 = 1.0;
        let mut moved_at = None;
        for k in 0..600 {
            let out = p.update(1.0 / 30.0, &a, &SPECS, &planet);
            min_alpha = min_alpha.min(out[0].1);
            if moved_at.is_none() && out[0].0.0 > 600.0 {
                moved_at = Some(k as f32 / 30.0);
            }
        }
        let t = moved_at.expect("the map must leave the covered corner");
        assert!((PERSIST..4.0).contains(&t), "moved after {t}s");
        assert!(min_alpha < 0.05, "it fades out before it moves");
        let out = settle(&mut p, &a, &SPECS, &planet, 1.0);
        assert!(out[0].1 > 0.99, "and fades back in");
        assert!(cost(out[0].0, &planet) < 0.05, "new corner is free");
        assert!(!overlap(out[0].0, out[1].0) && !overlap(out[0].0, out[2].0));
    }

    #[test]
    fn a_flickering_obstacle_does_not_make_a_panel_hop_around() {
        let a = one();
        let mut p = Placer::new();
        settle(&mut p, &a, &SPECS, &[], 2.0);
        let mut moves = 0;
        let mut last = p.update(0.0, &a, &SPECS, &[]);
        for k in 0..30 * 40 {
            // a small thing under the map every other second
            let obs = if (k / 30) % 2 == 0 {
                vec![circle(300.0, 150.0, 90.0)]
            } else {
                vec![]
            };
            let out = p.update(1.0 / 30.0, &a, &SPECS, &obs);
            if (out[0].0.0 - last[0].0.0).abs() > 1.0 || (out[0].0.1 - last[0].0.1).abs() > 1.0 {
                moves += 1;
            }
            last = out;
        }
        assert!(moves <= 2, "hopped {moves} times in 40 s");
    }

    #[test]
    fn second_monitor_is_used_when_the_first_is_busy() {
        let a = two();
        let mut p = Placer::new();
        // the action fills the whole left monitor
        let busy = [circle(960.0, 540.0, 900.0)];
        let out = settle(&mut p, &a, &SPECS, &busy, 12.0);
        for (r, _) in out {
            assert!(
                inside(r, a.works[1]),
                "{r:?} should be on the second monitor"
            );
        }
        for i in 0..3 {
            for j in i + 1..3 {
                assert!(!overlap(out[i].0, out[j].0), "{i} overlaps {j}");
            }
        }
    }

    #[test]
    fn inactive_panel_takes_no_space_and_size_changes_keep_the_corner() {
        let a = one();
        let mut p = Placer::new();
        let mut specs = SPECS;
        specs[2].active = false;
        let out = settle(&mut p, &a, &specs, &[], 2.0);
        assert_eq!(out[2].0, (0.0, 0.0, 0.0, 0.0));
        // the console grows (hovered): it stays in its top-right corner, growing downward
        let before = out[1].0;
        specs[1].size = (400.0, 900.0);
        let out = p.update(1.0 / 30.0, &a, &specs, &[]);
        assert_eq!((out[1].0.0, out[1].0.1), (before.0, before.1));
        assert!(out[1].0.3 > before.3);
    }

    #[test]
    fn tiny_or_odd_monitors_still_get_every_panel_inside_the_work_area() {
        for works in [
            vec![(0.0, 32.0, 1366.0, 736.0)],
            vec![(0.0, 32.0, 1080.0, 1888.0)],
            vec![(0.0, 32.0, 3440.0, 1408.0)],
            vec![(0.0, 0.0, 1280.0, 720.0), (1280.0, 0.0, 800.0, 600.0)],
        ] {
            let a = Area {
                works: works.clone(),
                primary: 0,
                margin: 24.0,
            };
            let mut p = Placer::new();
            let out = settle(&mut p, &a, &SPECS, &[], 3.0);
            for (r, _) in out {
                assert!(works.iter().any(|w| inside(r, *w)), "{r:?} off {works:?}");
            }
        }
    }
}
