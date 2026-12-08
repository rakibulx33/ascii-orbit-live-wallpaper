//! Where the floating panels (system map, status console, war report) sit.
//!
//! Each panel stands in the corner and on the screen set in the config and stays there.
//! Panels that share a corner stack instead of covering each other.
//!
//! Pure geometry, no GL and no clock, so it is testable.

/// x, y, w, h in canvas px.
pub type R = (f32, f32, f32, f32);

/// What a panel needs this frame.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// px
    pub size: (f32, f32),
    /// An inactive panel (an empty war report) takes no space and is not drawn.
    pub active: bool,
    pub at: Place,
}

/// A panel's configured spot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right
    pub corner: u8,
    /// 1 = left-most monitor, counting rightward; 0 = the outer monitor on the corner's side
    pub screen: u8,
}

/// The monitors the panels may use.
#[derive(Clone, Debug)]
pub struct Area {
    /// work areas (no top bar or dock), canvas-relative
    pub works: Vec<R>,
    pub primary: usize,
    pub margin: f32,
}

impl Area {
    fn monitor(&self, at: Place) -> usize {
        let mut order: Vec<usize> = (0..self.works.len()).collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (self.works[a], self.works[b]);
            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
        });
        let outer = if at.corner & 1 == 0 {
            0
        } else {
            order.len() - 1
        };
        // a screen that is not plugged in falls back to the outer one
        match usize::from(at.screen) {
            n if n >= 1 && n <= order.len() => order[n - 1],
            _ => order[outer],
        }
    }

    fn rect(&self, at: Place, size: (f32, f32)) -> R {
        let mon = self.monitor(at);
        let (w, m) = (self.works[mon], self.margin);
        let (pw, ph) = (size.0.min(w.2 - 2.0 * m), size.1.min(w.3 - 2.0 * m));
        let x = if at.corner & 1 == 0 {
            // the primary keeps clear of the desktop-icon column
            let left = if mon == self.primary {
                (w.2 * 0.08).max(m)
            } else {
                m
            };
            w.0 + left
        } else {
            w.0 + w.2 - pw - m
        };
        let y = if at.corner & 2 == 0 {
            w.1 + m
        } else {
            w.1 + w.3 - ph - m
        };
        (x, y, pw, ph)
    }
}

fn overlap(a: R, b: R) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// Each panel's rectangle (all zero when inactive). Earlier panels get the corner itself;
/// a later one that would cover them moves down from a top corner, up from a bottom one.
pub fn place(area: &Area, specs: &[Spec; 3]) -> [R; 3] {
    let mut out: [R; 3] = [(0.0, 0.0, 0.0, 0.0); 3];
    for i in 0..3 {
        let s = specs[i];
        if !s.active {
            continue;
        }
        let mut r = area.rect(s.at, s.size);
        for _ in 0..i {
            let Some(t) = out[..i].iter().find(|t| t.2 > 0.0 && overlap(**t, r)) else {
                break;
            };
            r.1 = if s.at.corner & 2 == 0 {
                t.1 + t.3 + area.margin * 0.5
            } else {
                t.1 - r.3 - area.margin * 0.5
            };
        }
        // ponytail: a column too tall for its screen overlaps rather than leaving it
        let w = area.works[area.monitor(s.at)];
        r.1 = r.1.min(w.1 + w.3 - r.3).max(w.1);
        out[i] = r;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn specs(at: [(u8, u8); 3]) -> [Spec; 3] {
        let size = [(400.0, 270.0), (400.0, 612.0), (400.0, 90.0)];
        std::array::from_fn(|i| Spec {
            size: size[i],
            active: true,
            at: Place {
                corner: at[i].0,
                screen: at[i].1,
            },
        })
    }
    fn two() -> Area {
        Area {
            // listed right-hand monitor first: screens count by position, not by index
            works: vec![(1920.0, 0.0, 1920.0, 1080.0), (0.0, 32.0, 1920.0, 1048.0)],
            primary: 1,
            margin: 24.0,
        }
    }

    #[test]
    fn defaults_take_the_outer_corners_clear_of_the_icons() {
        let out = place(&two(), &specs([(0, 0), (1, 0), (2, 0)]));
        assert_eq!((out[0].0, out[0].1), (1920.0 * 0.08, 56.0));
        assert_eq!((out[1].0, out[1].1), (3840.0 - 424.0, 24.0));
        assert!((out[2].0 - 153.6).abs() < 0.01 && out[2].1 == 1080.0 - 114.0);
    }

    #[test]
    fn chosen_screen_and_corner_are_used_and_a_missing_screen_falls_back() {
        let out = place(&two(), &specs([(3, 2), (0, 2), (1, 7)]));
        assert_eq!((out[0].0, out[0].1), (3840.0 - 424.0, 1080.0 - 294.0));
        assert_eq!((out[1].0, out[1].1), (1944.0, 24.0));
        assert_eq!(out[2].0, 3840.0 - 424.0);
    }

    #[test]
    fn panels_sharing_a_corner_stack() {
        for corner in 0..4 {
            let out = place(&two(), &specs([(corner, 1); 3]));
            for i in 0..3 {
                for j in i + 1..3 {
                    assert!(!overlap(out[i], out[j]), "corner {corner}: {out:?}");
                }
            }
        }
    }

    #[test]
    fn inactive_panel_takes_no_space() {
        let mut s = specs([(0, 0); 3]);
        s[0].active = false;
        let out = place(&two(), &s);
        assert_eq!(out[0], (0.0, 0.0, 0.0, 0.0));
        assert_eq!(out[1].1, 56.0);
    }

    #[test]
    fn tiny_monitor_keeps_every_panel_inside() {
        let w = (0.0, 0.0, 800.0, 600.0);
        let a = Area {
            works: vec![w],
            primary: 0,
            margin: 24.0,
        };
        for r in place(&a, &specs([(0, 0); 3])) {
            assert!(r.0 >= 0.0 && r.1 >= 0.0 && r.0 + r.2 <= w.2 && r.1 + r.3 <= w.3);
        }
    }
}
