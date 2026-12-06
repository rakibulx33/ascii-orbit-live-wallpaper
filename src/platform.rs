//! X11 window + EGL context.
//!
//! The window is a borderless _NET_WM_WINDOW_TYPE_DESKTOP spanning every
//! monitor with an empty input shape (clicks fall through to the desktop).
//! On GNOME Wayland it runs under Xwayland, where Mutter keeps DESKTOP windows
//! below everything. Never set _NET_WM_STATE_BELOW: Mutter then lifts the
//! window above DING's desktop icons (see docs/ARCHITECTURE.md).
//!
//! Xlib opens the display (dlopen'd) because NVIDIA's EGL only accepts an
//! Xlib Display*; x11rb then talks XCB over the same connection.

use khronos_egl as egl;
use libloading::Library;
use std::ffi::c_void;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

type Egl = egl::Instance<egl::Dynamic<Library, egl::EGL1_4>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// whole canvas in root coordinates
    pub canvas: Rect,
    /// monitors and their work areas, canvas-relative
    pub mons: Vec<Rect>,
    pub works: Vec<Rect>,
    pub primary: usize,
}

impl Layout {
    /// A made-up monitor setup, for tests and `--snap --layout`: xrandr-style `WxH[+X+Y][*]`
    /// per monitor, comma separated, e.g. `1920x1080*,2560x1440+1920+120`.
    /// Without `+X+Y` a monitor sits right of the previous one, top-aligned. `*` marks the
    /// primary (default: the first). The primary gets a 32 px top bar, like GNOME's.
    pub fn parse(spec: &str) -> Result<Layout, String> {
        let bad = || format!("layout `{spec}`: want WxH[+X+Y][*],... e.g. 1920x1080,1920x1080");
        let mut mons: Vec<Rect> = Vec::new();
        let mut primary = None;
        for part in spec.split(',') {
            let mut t = part.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(star) = t.strip_suffix('*') {
                primary = Some(mons.len());
                t = star;
            }
            let mut it = t.split('+');
            let (w, h) = it.next().and_then(|s| s.split_once('x')).ok_or_else(bad)?;
            let (w, h): (i32, i32) = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
            if !(320..=16384).contains(&w) || !(240..=16384).contains(&h) {
                return Err(bad());
            }
            let x = match it.next() {
                Some(a) => a.parse().map_err(|_| bad())?,
                None => mons.last().map_or(0, |m| m.x + m.w),
            };
            let y = match it.next() {
                Some(a) => a.parse().map_err(|_| bad())?,
                None => 0,
            };
            mons.push(Rect { x, y, w, h });
        }
        if mons.is_empty() {
            return Err(bad());
        }
        let primary = primary.unwrap_or(0);
        let x0 = mons.iter().map(|m| m.x).min().unwrap_or(0);
        let x1 = mons.iter().map(|m| m.x + m.w).max().unwrap_or(0);
        let y1 = mons.iter().map(|m| m.y + m.h).max().unwrap_or(0);
        let mons: Vec<Rect> = mons.iter().map(|m| Rect { x: m.x - x0, ..*m }).collect();
        let works = mons
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if i == primary {
                    Rect {
                        y: m.y + 32,
                        h: m.h - 32,
                        ..*m
                    }
                } else {
                    *m
                }
            })
            .collect();
        Ok(Layout {
            canvas: Rect {
                x: 0,
                y: 0,
                w: x1 - x0,
                h: y1,
            },
            mons,
            works,
            primary,
        })
    }
}

pub struct Platform {
    _x11: Library,
    _x11xcb: Library,
    pub conn: XCBConnection,
    pub root: Window,
    pub win: Window,
    pub layout: Layout,
    egl: Egl,
    edpy: egl::Display,
    surf: egl::Surface,
    _ctx: egl::Context,
    atoms: Atoms,
    pub size: (i32, i32),
}

struct Atoms {
    active: Atom,
    state: Atom,
    fullscreen: Atom,
    workarea: Atom,
}

fn atom(c: &XCBConnection, name: &str) -> Atom {
    c.intern_atom(false, name.as_bytes())
        .ok()
        .and_then(|r| r.reply().ok())
        .map(|r| r.atom)
        .unwrap_or(0)
}

impl Platform {
    /// `headless`: no window, render into a pbuffer of the canvas size (for --snap).
    pub fn open(
        headless: bool,
        primary_only: bool,
        fake: Option<Layout>,
    ) -> Result<Platform, String> {
        // SAFETY: well-known libX11 entry points with their documented C signatures.
        let x11 = unsafe { Library::new("libX11.so.6") }.map_err(|e| format!("libX11: {e}"))?;
        let x11xcb =
            unsafe { Library::new("libX11-xcb.so.1") }.map_err(|e| format!("libX11-xcb: {e}"))?;
        let (xcb, screen, dpy) = unsafe {
            let open: libloading::Symbol<unsafe extern "C" fn(*const i8) -> *mut c_void> =
                x11.get(b"XOpenDisplay\0").map_err(|e| e.to_string())?;
            let dpy = open(std::ptr::null());
            if dpy.is_null() {
                return Err(
                    "cannot open X display (is DISPLAY set? On Wayland, Xwayland is needed)".into(),
                );
            }
            let def: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> i32> =
                x11.get(b"XDefaultScreen\0").map_err(|e| e.to_string())?;
            let get_xcb: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> *mut c_void> =
                x11xcb
                    .get(b"XGetXCBConnection\0")
                    .map_err(|e| e.to_string())?;
            let owner: libloading::Symbol<unsafe extern "C" fn(*mut c_void, i32)> = x11xcb
                .get(b"XSetEventQueueOwner\0")
                .map_err(|e| e.to_string())?;
            owner(dpy, 1); // XCBOwnsEventQueue
            (get_xcb(dpy), def(dpy), dpy)
        };
        // SAFETY: xcb comes from a live Display that outlives the process; we never drop it.
        let conn = unsafe { XCBConnection::from_raw_xcb_connection(xcb, false) }
            .map_err(|e| e.to_string())?;
        let scr = &conn.setup().roots[screen.max(0) as usize];
        let root = scr.root;
        let atoms = Atoms {
            active: atom(&conn, "_NET_ACTIVE_WINDOW"),
            state: atom(&conn, "_NET_WM_STATE"),
            fullscreen: atom(&conn, "_NET_WM_STATE_FULLSCREEN"),
            workarea: atom(&conn, "_NET_WORKAREA"),
        };
        let layout = match fake.filter(|_| headless) {
            Some(l) => l,
            None => query_layout(&conn, root, &atoms, scr, primary_only),
        };

        // ---- EGL. Prefer Mesa: on hybrid laptops that keeps the wallpaper on the
        // integrated GPU and avoids loading (and waking) the discrete one.
        // glvnd reads this before libEGL initialises; main() retries without it.
        const MESA: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";
        if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_none()
            && std::env::var_os("ASCII_ORBIT_ANY_GPU").is_none()
            && std::path::Path::new(MESA).exists()
        {
            // SAFETY: single-threaded at this point; nothing else reads the environment concurrently.
            unsafe { std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", MESA) };
        }
        // SAFETY: loads the system libEGL; symbols are resolved lazily by khronos-egl.
        let egl: Egl = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required() }
            .map_err(|e| format!("libEGL: {e}"))?;
        let edpy = unsafe { egl.get_display(dpy as egl::NativeDisplayType) }
            .ok_or("eglGetDisplay failed")?;
        egl.initialize(edpy)
            .map_err(|e| format!("eglInitialize: {e}"))?;
        let surf_bit = if headless {
            egl::PBUFFER_BIT
        } else {
            egl::WINDOW_BIT
        };
        let cfg_attrs = [
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::SURFACE_TYPE,
            surf_bit,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_BIT,
            egl::NONE,
        ];
        let cfg = egl
            .choose_first_config(edpy, &cfg_attrs)
            .map_err(|e| e.to_string())?
            .ok_or("no EGL config with OpenGL + RGB8")?;
        egl.bind_api(egl::OPENGL_API).map_err(|e| e.to_string())?;
        let ctx_attrs = [
            egl::CONTEXT_MAJOR_VERSION,
            3,
            egl::CONTEXT_MINOR_VERSION,
            3,
            egl::CONTEXT_OPENGL_PROFILE_MASK,
            egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
            egl::NONE,
        ];
        let ctx = egl
            .create_context(edpy, cfg, None, &ctx_attrs)
            .map_err(|_| "this GPU/driver has no OpenGL 3.3 core context (needed)".to_string())?;
        let c = layout.canvas;
        let (win, surf) = if headless {
            let s = egl
                .create_pbuffer_surface(edpy, cfg, &[egl::WIDTH, c.w, egl::HEIGHT, c.h, egl::NONE])
                .map_err(|e| format!("pbuffer: {e}"))?;
            (0, s)
        } else {
            let vid = egl
                .get_config_attrib(edpy, cfg, egl::NATIVE_VISUAL_ID)
                .unwrap_or(0) as u32;
            let vid = if vid == 0 { scr.root_visual } else { vid };
            let depth = scr
                .allowed_depths
                .iter()
                .find(|d| d.visuals.iter().any(|v| v.visual_id == vid))
                .map(|d| d.depth)
                .unwrap_or(scr.root_depth);
            let win = create_window(&conn, root, vid, depth, c).map_err(|e| e.to_string())?;
            // SAFETY: win is a live X window created with the config's visual.
            let s =
                unsafe { egl.create_window_surface(edpy, cfg, win as egl::NativeWindowType, None) }
                    .map_err(|e| format!("window surface: {e}"))?;
            (win, s)
        };
        egl.make_current(edpy, Some(surf), Some(surf), Some(ctx))
            .map_err(|e| e.to_string())?;
        let _ = egl.swap_interval(edpy, 0); // we pace frames ourselves
        if !headless {
            let _ = conn.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE);
            let _ = conn.flush();
        }
        Ok(Platform {
            _x11: x11,
            _x11xcb: x11xcb,
            conn,
            root,
            win,
            size: (c.w, c.h),
            layout,
            egl,
            edpy,
            surf,
            _ctx: ctx,
            atoms,
        })
    }

    pub fn gl(&self) -> glow::Context {
        let gl_lib =
            unsafe { Library::new("libGL.so.1").or_else(|_| Library::new("libOpenGL.so.0")) }.ok();
        // SAFETY: the loader returns GL entry points for the current context.
        unsafe {
            glow::Context::from_loader_function(|name| {
                if let Some(f) = self.egl.get_proc_address(name) {
                    return f as *const c_void;
                }
                let sym = format!("{name}\0");
                gl_lib
                    .as_ref()
                    .and_then(|l| l.get::<*const c_void>(sym.as_bytes()).ok().map(|s| *s))
                    .unwrap_or(std::ptr::null())
            })
        }
    }

    pub fn swap(&self) {
        let _ = self.egl.swap_buffers(self.edpy, self.surf);
    }

    pub fn fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.conn.as_raw_fd()
    }

    /// Drain X events. Returns true when the monitor layout changed.
    pub fn events(&mut self, primary_only: bool) -> bool {
        let mut changed = false;
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::RandrScreenChangeNotify(_) => changed = true,
                Event::ConfigureNotify(e) if e.window == self.win => {
                    self.size = (e.width as i32, e.height as i32)
                }
                _ => {}
            }
        }
        if changed {
            let scr = &self.conn.setup().roots[0];
            let l = query_layout(&self.conn, self.root, &self.atoms, scr, primary_only);
            if l != self.layout {
                let c = l.canvas;
                let _ = self.conn.configure_window(
                    self.win,
                    &ConfigureWindowAux::new()
                        .x(c.x)
                        .y(c.y)
                        .width(c.w as u32)
                        .height(c.h as u32)
                        .stack_mode(StackMode::BELOW),
                );
                let _ = self.conn.flush();
                self.layout = l;
                return true;
            }
        }
        false
    }

    /// Pointer in root coordinates (fallback when the shell extension is missing).
    /// Under Wayland this only updates while the pointer is over X windows.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        let r = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some((r.root_x as i32, r.root_y as i32))
    }

    /// Is the active (X) window fullscreen? Fallback pause signal without the extension.
    pub fn active_fullscreen(&self) -> bool {
        let a = &self.atoms;
        let Some(w) = self
            .conn
            .get_property(false, self.root, a.active, AtomEnum::WINDOW, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut v| v.next()))
        else {
            return false;
        };
        if w == 0 || w == self.win {
            return false;
        }
        self.conn
            .get_property(false, w, a.state, AtomEnum::ATOM, 0, 32)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|mut v| v.any(|x| x == a.fullscreen)))
            .unwrap_or(false)
    }
}

fn create_window(
    conn: &XCBConnection,
    root: Window,
    visual: u32,
    depth: u8,
    c: Rect,
) -> Result<Window, Box<dyn std::error::Error>> {
    let cmap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, cmap, root, visual)?;
    let win = conn.generate_id()?;
    conn.create_window(
        depth,
        win,
        root,
        c.x as i16,
        c.y as i16,
        c.w as u16,
        c.h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        visual,
        &CreateWindowAux::new()
            .colormap(cmap)
            .background_pixel(0)
            .border_pixel(0)
            .event_mask(EventMask::STRUCTURE_NOTIFY),
    )?;
    let a = |n: &str| atom(conn, n);
    let title = b"ascii-orbit-wallpaper";
    conn.change_property8(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        title,
    )?;
    conn.change_property8(
        PropMode::REPLACE,
        win,
        a("_NET_WM_NAME"),
        a("UTF8_STRING"),
        title,
    )?;
    conn.change_property8(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"ascii-orbit\0ascii-orbit\0",
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        win,
        a("_NET_WM_WINDOW_TYPE"),
        AtomEnum::ATOM,
        &[a("_NET_WM_WINDOW_TYPE_DESKTOP")],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        win,
        a("_NET_WM_STATE"),
        AtomEnum::ATOM,
        &[
            a("_NET_WM_STATE_STICKY"),
            a("_NET_WM_STATE_SKIP_TASKBAR"),
            a("_NET_WM_STATE_SKIP_PAGER"),
        ],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        win,
        a("_NET_WM_DESKTOP"),
        AtomEnum::CARDINAL,
        &[0xFFFF_FFFF],
    )?;
    let motif = a("_MOTIF_WM_HINTS");
    conn.change_property32(PropMode::REPLACE, win, motif, motif, &[2, 0, 0, 0, 0])?; // no decorations
    conn.change_property32(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_HINTS,
        AtomEnum::WM_HINTS,
        &[1, 0, 0, 0, 0, 0, 0, 0, 0],
    )?; // never take focus
    // empty input region: every click falls through to the desktop below
    conn.shape_rectangles(
        shape::SO::SET,
        shape::SK::INPUT,
        ClipOrdering::UNSORTED,
        win,
        0,
        0,
        &[],
    )?;
    conn.map_window(win)?;
    conn.configure_window(
        win,
        &ConfigureWindowAux::new()
            .x(c.x)
            .y(c.y)
            .width(c.w as u32)
            .height(c.h as u32)
            .stack_mode(StackMode::BELOW),
    )?;
    conn.flush()?;
    Ok(win)
}

fn query_layout(
    conn: &XCBConnection,
    root: Window,
    atoms: &Atoms,
    scr: &Screen,
    primary_only: bool,
) -> Layout {
    let mut mons: Vec<(Rect, bool)> = conn
        .randr_get_monitors(root, true)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| {
            r.monitors
                .iter()
                .map(|m| {
                    (
                        Rect {
                            x: m.x as i32,
                            y: m.y as i32,
                            w: m.width as i32,
                            h: m.height as i32,
                        },
                        m.primary,
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if mons.is_empty() {
        mons.push((
            Rect {
                x: 0,
                y: 0,
                w: scr.width_in_pixels as i32,
                h: scr.height_in_pixels as i32,
            },
            true,
        ));
    }
    let mut primary = mons.iter().position(|m| m.1).unwrap_or(0);
    if primary_only {
        mons = vec![mons[primary]];
        primary = 0;
    }
    let x0 = mons.iter().map(|m| m.0.x).min().unwrap_or(0);
    let y0 = mons.iter().map(|m| m.0.y).min().unwrap_or(0);
    let x1 = mons.iter().map(|m| m.0.x + m.0.w).max().unwrap_or(1920);
    let y1 = mons.iter().map(|m| m.0.y + m.0.h).max().unwrap_or(1080);
    // _NET_WORKAREA is one rect for the whole screen on GNOME: intersect it with each monitor
    let wa = conn
        .get_property(false, root, atoms.workarea, AtomEnum::CARDINAL, 0, 4)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
        .filter(|v| v.len() == 4)
        .map(|v| Rect {
            x: v[0] as i32,
            y: v[1] as i32,
            w: v[2] as i32,
            h: v[3] as i32,
        });
    let works = mons
        .iter()
        .map(|(m, _)| {
            let w = match wa {
                Some(a) => {
                    let (x, y) = (m.x.max(a.x), m.y.max(a.y));
                    let (r, b) = ((m.x + m.w).min(a.x + a.w), (m.y + m.h).min(a.y + a.h));
                    if r - x > 200 && b - y > 200 {
                        Rect {
                            x,
                            y,
                            w: r - x,
                            h: b - y,
                        }
                    } else {
                        *m
                    }
                }
                None => *m,
            };
            Rect {
                x: w.x - x0,
                y: w.y - y0,
                ..w
            }
        })
        .collect();
    Layout {
        canvas: Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        },
        mons: mons
            .iter()
            .map(|(m, _)| Rect {
                x: m.x - x0,
                y: m.y - y0,
                ..*m
            })
            .collect(),
        works,
        primary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_layouts() {
        let l = Layout::parse("1920x1080,2560x1440+1920+120*").unwrap();
        assert_eq!(l.primary, 1);
        assert_eq!(
            l.canvas,
            Rect {
                x: 0,
                y: 0,
                w: 4480,
                h: 1560
            }
        );
        assert_eq!(
            l.mons[1],
            Rect {
                x: 1920,
                y: 120,
                w: 2560,
                h: 1440
            }
        );
        // the primary has a top bar, the other monitor does not
        assert_eq!(l.works[1].h, 1440 - 32);
        assert_eq!(l.works[0], l.mons[0]);
        // offsets that start left of 0 shift the canvas
        assert!(Layout::parse("100x100").is_err());
        assert!(Layout::parse("nonsense").is_err());
        let single = Layout::parse("1080x1920").unwrap();
        assert_eq!(
            (single.canvas.w, single.canvas.h, single.primary),
            (1080, 1920, 0)
        );
    }
}
