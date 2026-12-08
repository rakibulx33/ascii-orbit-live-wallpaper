//! ~/.config/ascii-orbit/config: plain `key = value` lines, `#` comments.
//! Written with defaults on first run; re-read on SIGHUP.

use crate::feed::Privacy;
use crate::panels::Place;
use std::fs;
use std::path::PathBuf;

pub const DEFAULTS: &str = "\
# ascii-orbit settings. Apply with: ascii-orbit reload  (or log out and in)
fps = 30            # while the pointer moves
idle_fps = 15       # calm scene, pointer still
battery_fps = 12    # cap on battery
intensity = 0.6     # brightness 0.2 .. 1.5
bloom = 0.3
cursor = 0.4        # mouse glow, wake and ripple 0 .. 2
hud = on            # system HUD + war log on the right-most monitor
privacy = off       # off | ips (mask remote IPs) | full (also hide other users' process names)
monitors = all      # all | primary
clicks = on         # click the desktop for a shockwave (needs the input group)
console = mini      # status panel: off | mini | full
# panel spots: top-left | top-right | bottom-left | bottom-right
map_corner = top-left
console_corner = top-right
report_corner = bottom-left
# screen 1 is the left-most; auto = the outer screen on the corner's side
map_screen = auto
console_screen = auto
report_screen = auto
speed = 1.0         # animation pace 0.4 .. 2.0
spin = 1.0          # planet spin 0 .. 2
zoom_min = 0.25     # scroll-wheel zoom range: < 1 pulls back to the whole system
zoom_max = 3.0      # > 1 flies in close
camera = director   # director (films on its own) | both (director until you steer) | manual
camera_speed = 1.0  # how fast the director glides and cuts 0.25 .. 3
labels = auto       # world labels: auto (near / hovered) | always | off
orbit_lines = on    # faint orbits on the ecliptic
nebula = 0.6        # deep-sky nebula haze 0 .. 1
shot_titles = on    # name each camera shot as it starts
color_drift = on    # colours slowly circle the hue wheel
drift_minutes = 4   # minutes per full colour cycle (1 .. 30)
planet_hi = #8ff5d8
planet_mid = #2fb5d0
planet_lo = #6a3fd0
ring = #f2c879
";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Labels {
    Auto,
    Always,
    Off,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: f32,
    pub idle_fps: f32,
    pub battery_fps: f32,
    pub intensity: f32,
    pub bloom: f32,
    pub cursor: f32,
    pub hud: bool,
    pub privacy: Privacy,
    pub primary_only: bool,
    pub clicks: bool,
    pub console_full: bool,
    /// system map, status console, war report
    pub places: [Place; 3],
    pub speed: f32,
    pub spin: f32,
    pub zoom: (f32, f32),
    /// director allowed / user steering allowed
    pub director: bool,
    pub manual: bool,
    pub camera_speed: f32,
    pub labels: Labels,
    pub orbit_lines: bool,
    pub nebula: f32,
    pub shot_titles: bool,
    pub drift: Option<f32>,
    pub planet: [[f32; 3]; 3],
    pub ring: [f32; 3],
}

pub fn dir(env: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(env) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback),
    }
}

pub fn path() -> PathBuf {
    dir("XDG_CONFIG_HOME", ".config").join("ascii-orbit/config")
}

fn hex(s: &str) -> Option<[f32; 3]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = |i: usize| {
        u8::from_str_radix(&s[i..i + 2], 16)
            .ok()
            .map(|x| x as f32 / 255.0)
    };
    Some([v(0)?, v(2)?, v(4)?])
}

pub fn parse(text: &str) -> Config {
    let mut c = parse_inner(DEFAULTS);
    apply(&mut c, text);
    c
}

fn parse_inner(text: &str) -> Config {
    let mut c = Config {
        fps: 30.0,
        idle_fps: 15.0,
        battery_fps: 12.0,
        intensity: 0.6,
        bloom: 0.3,
        cursor: 0.4,
        hud: true,
        privacy: Privacy::Off,
        primary_only: false,
        clicks: true,
        console_full: false,
        places: [0, 1, 2].map(|corner| Place { corner, screen: 0 }),
        speed: 1.0,
        spin: 1.0,
        zoom: (0.25, 3.0),
        director: true,
        manual: false,
        camera_speed: 1.0,
        labels: Labels::Auto,
        orbit_lines: true,
        nebula: 0.6,
        shot_titles: true,
        drift: Some(240.0),
        planet: [[0.56, 0.96, 0.85], [0.18, 0.71, 0.82], [0.42, 0.25, 0.82]],
        ring: [0.95, 0.78, 0.47],
    };
    apply(&mut c, text);
    c
}

fn apply(c: &mut Config, text: &str) {
    for line in text.lines() {
        // `# ` (hash + space) starts a comment, so colours like #ffd166 survive
        let line = if line.trim_start().starts_with('#') {
            ""
        } else {
            match line
                .match_indices('#')
                .find(|(i, _)| matches!(line.as_bytes().get(i + 1), None | Some(b' ')))
            {
                Some((i, _)) => &line[..i],
                None => line,
            }
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let f = |lo: f32, hi: f32| v.parse::<f32>().ok().map(|x| x.clamp(lo, hi));
        let on = matches!(v, "on" | "true" | "yes" | "1");
        match k {
            "fps" => c.fps = f(2.0, 60.0).unwrap_or(c.fps),
            "idle_fps" => c.idle_fps = f(1.0, 60.0).unwrap_or(c.idle_fps),
            "battery_fps" => c.battery_fps = f(1.0, 60.0).unwrap_or(c.battery_fps),
            "intensity" => c.intensity = f(0.2, 1.5).unwrap_or(c.intensity),
            "bloom" => c.bloom = f(0.0, 1.0).unwrap_or(c.bloom),
            "cursor" => c.cursor = f(0.0, 2.0).unwrap_or(c.cursor),
            "hud" => c.hud = on,
            "console" => {
                c.hud = v != "off";
                c.console_full = v == "full";
            }
            "map_corner" => set_corner(&mut c.places[0], v),
            "console_corner" => set_corner(&mut c.places[1], v),
            "report_corner" => set_corner(&mut c.places[2], v),
            "map_screen" => c.places[0].screen = v.parse().unwrap_or(0),
            "console_screen" => c.places[1].screen = v.parse().unwrap_or(0),
            "report_screen" => c.places[2].screen = v.parse().unwrap_or(0),
            "speed" => c.speed = f(0.4, 2.0).unwrap_or(c.speed),
            "spin" => c.spin = f(0.0, 2.0).unwrap_or(c.spin),
            "zoom_min" => c.zoom.0 = f(0.15, 1.0).unwrap_or(c.zoom.0),
            "zoom_max" => c.zoom.1 = f(1.0, 4.0).unwrap_or(c.zoom.1),
            "camera" => {
                (c.director, c.manual) = match v {
                    "both" => (true, true),
                    "manual" => (false, true),
                    _ => (true, false),
                }
            }
            "labels" => {
                c.labels = match v {
                    "always" => Labels::Always,
                    "off" => Labels::Off,
                    _ => Labels::Auto,
                }
            }
            "orbit_lines" => c.orbit_lines = on,
            "nebula" => c.nebula = f(0.0, 1.0).unwrap_or(c.nebula),
            "camera_speed" => c.camera_speed = f(0.25, 3.0).unwrap_or(c.camera_speed),
            "shot_titles" => c.shot_titles = on,
            "color_drift" => {
                c.drift = if on {
                    Some(c.drift.unwrap_or(240.0))
                } else {
                    None
                }
            }
            "drift_minutes" => {
                if let (Some(m), Some(_)) = (f(1.0, 30.0), c.drift) {
                    c.drift = Some(m * 60.0)
                }
            }
            "clicks" => c.clicks = on,
            "monitors" => c.primary_only = v == "primary",
            "privacy" => {
                c.privacy = match v {
                    "ips" => Privacy::Ips,
                    "full" => Privacy::Full,
                    _ => Privacy::Off,
                }
            }
            "planet_hi" => c.planet[0] = hex(v).unwrap_or(c.planet[0]),
            "planet_mid" => c.planet[1] = hex(v).unwrap_or(c.planet[1]),
            "planet_lo" => c.planet[2] = hex(v).unwrap_or(c.planet[2]),
            "ring" => c.ring = hex(v).unwrap_or(c.ring),
            _ => {}
        }
    }
}

const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

fn set_corner(p: &mut Place, v: &str) {
    if let Some(i) = CORNERS.iter().position(|c| *c == v) {
        p.corner = i as u8;
    }
}

pub fn load() -> Config {
    let p = path();
    match fs::read_to_string(&p) {
        Ok(s) => parse(&s),
        Err(_) => {
            if let Some(d) = p.parent() {
                let _ = fs::create_dir_all(d);
            }
            let _ = fs::write(&p, DEFAULTS);
            parse(DEFAULTS)
        }
    }
}

/// Rewrite one key, keeping the user's other lines and comments.
pub fn set(key: &str, value: &str) -> std::io::Result<()> {
    let p = path();
    let text = fs::read_to_string(&p).unwrap_or_else(|_| DEFAULTS.to_string());
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            if l.split('=').next().map(str::trim) == Some(key) {
                found = true;
                format!("{key} = {value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        out.push(format!("{key} = {value}"));
    }
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&p, out.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_values_comments_colours() {
        let c = parse(
            "fps = 99 # too high\nhud = off\nprivacy = full\nring = #ff0000\nbogus line\nbloom = x",
        );
        assert_eq!(c.fps, 60.0);
        assert!(!c.hud);
        assert_eq!(c.privacy, Privacy::Full);
        assert_eq!(c.ring, [1.0, 0.0, 0.0]);
        assert_eq!(c.bloom, 0.3);
        let d = parse(DEFAULTS);
        assert_eq!(d.planet[0], hex("#8ff5d8").unwrap());
        assert_eq!((d.speed, d.spin, d.zoom), (1.0, 1.0, (0.25, 3.0)));
        assert!(d.director && !d.manual && d.orbit_lines && d.labels == Labels::Auto);
        assert_eq!(d.camera_speed, 1.0);
        let b = parse("camera = both\ncamera_speed = 9");
        assert!(b.director && b.manual && b.camera_speed == 3.0);
        assert_eq!(d.drift, Some(240.0));
        let c = parse(
            "console = full\nspeed = 9\nzoom_min = 0.1\ncolor_drift = on\ndrift_minutes = 10",
        );
        assert!(c.hud && c.console_full && c.speed == 2.0 && c.zoom.0 == 0.15);
        let m = parse("camera = manual\nlabels = off\nnebula = 7");
        assert!(!m.director && m.manual && m.labels == Labels::Off && m.nebula == 1.0);
        assert_eq!(c.drift, Some(600.0));
        assert_eq!(parse("color_drift = off").drift, None);
        assert!(!parse("console = off").hud);
        let p = parse("map_corner = bottom-right\nmap_screen = 2\nconsole_corner = nope");
        assert_eq!((p.places[0].corner, p.places[0].screen), (3, 2));
        assert_eq!((p.places[1].corner, p.places[1].screen), (1, 0));
        assert!(parse("hud = on").hud, "old key still works");
    }
}
