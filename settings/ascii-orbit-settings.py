#!/usr/bin/env python3
"""ascii-orbit settings: GTK4 + libadwaita front end for ~/.config/ascii-orbit/config.

Changes apply live: write the config atomically, then `ascii-orbit reload`.
Ranges and defaults mirror src/config.rs (settings/test_config.py checks they match).
"""
import json
import os
import re
import shutil
import sys

# --------------------------------------------------------------- config model

DEFAULTS = {
    "fps": "30", "idle_fps": "15", "battery_fps": "12",
    "intensity": "0.6", "bloom": "0.3", "cursor": "0.4",
    "console": "mini",
    "map_corner": "top-left", "console_corner": "top-right", "report_corner": "bottom-left",
    "map_screen": "auto", "console_screen": "auto", "report_screen": "auto",
    "privacy": "off", "monitors": "all", "clicks": "on",
    "speed": "1.0", "spin": "1.0", "zoom_min": "0.25", "zoom_max": "3.0",
    "camera": "director", "camera_speed": "1.0", "labels": "auto", "orbit_lines": "on", "nebula": "0.6", "shot_titles": "on",
    "color_drift": "on", "drift_minutes": "4",
    "planet_hi": "#8ff5d8", "planet_mid": "#2fb5d0", "planet_lo": "#6a3fd0",
    "ring": "#f2c879",
}
RANGES = {
    "fps": (2, 60), "idle_fps": (1, 60), "battery_fps": (1, 60),
    "intensity": (0.2, 1.5), "bloom": (0, 1), "cursor": (0, 2),
    "speed": (0.4, 2), "spin": (0, 2), "zoom_min": (0.15, 1), "zoom_max": (1, 4),
    "nebula": (0, 1), "camera_speed": (0.25, 3),
    "drift_minutes": (1, 30),
}
HEX = re.compile(r"^#[0-9a-fA-F]{6}$")


def config_path():
    base = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
    return os.path.join(base, "ascii-orbit", "config")


def strip_comment(line):
    """Same rule as Rust: '# ' (hash + space) or a leading '#' starts a comment."""
    if line.lstrip().startswith("#"):
        return "", line
    for m in re.finditer("#", line):
        i = m.start()
        if i + 1 == len(line) or line[i + 1] == " ":
            return line[:i], line[i:]
    return line, ""


def clamp(key, v):
    lo, hi = RANGES[key]
    return min(max(v, lo), hi)


def parse(text):
    """Return {key: value} merged over DEFAULTS, validated like the Rust parser."""
    out = dict(DEFAULTS)
    for line in text.splitlines():
        body, _ = strip_comment(line)
        if "=" not in body:
            continue
        k, v = (s.strip() for s in body.split("=", 1))
        if k == "hud":
            out["console"] = "mini" if v in ("on", "true", "yes", "1") else "off"
        elif k in RANGES:
            try:
                n = clamp(k, float(v))
            except ValueError:
                continue
            out[k] = str(int(n)) if k.endswith("fps") or k == "drift_minutes" else f"{n:g}"
        elif k in ("planet_hi", "planet_mid", "planet_lo", "ring"):
            if HEX.match(v):
                out[k] = v.lower()
        elif k in DEFAULTS:
            out[k] = v
    return out


def render(text, updates):
    """Rewrite `text` with `updates` applied; keeps comments and unknown lines."""
    lines, seen = text.splitlines(), set()
    for i, line in enumerate(lines):
        body, comment = strip_comment(line)
        if "=" not in body:
            continue
        k = body.split("=", 1)[0].strip()
        if k in updates:
            seen.add(k)
            pad = "  " if comment else ""
            lines[i] = f"{k} = {updates[k]}{pad}{comment}"
    lines += [f"{k} = {v}" for k, v in updates.items() if k not in seen]
    return "\n".join(lines) + "\n"


def save(updates, path=None):
    path = path or config_path()
    try:
        with open(path) as f:
            text = f.read()
    except FileNotFoundError:
        text = ""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        f.write(render(text, updates))
    os.replace(tmp, path)


def load(path=None):
    try:
        with open(path or config_path()) as f:
            return parse(f.read())
    except FileNotFoundError:
        return dict(DEFAULTS)


PRESETS = [
    ("Aurora", "Teal and violet", ["#8ff5d8", "#2fb5d0", "#6a3fd0", "#f2c879"]),
    ("Ember", "Warm fire", ["#ffd28a", "#ff7a3d", "#b3261e", "#ffe6a8"]),
    ("Ocean", "Deep blue", ["#9be7ff", "#2f7fd0", "#1b2f8f", "#7fffd4"]),
    ("Mono", "Quiet greys", ["#f0f0f0", "#a0a0a0", "#505050", "#d0d0d0"]),
    ("Sakura", "Soft pink", ["#ffd1e3", "#ff8fb8", "#a04a9c", "#ffe4a8"]),
    ("Matrix", "Green terminal", ["#b6ffb0", "#35d04a", "#0d6b2a", "#9dff7a"]),
]
COLOR_KEYS = ["planet_hi", "planet_mid", "planet_lo", "ring"]


def autostart_path():
    base = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
    return os.path.join(base, "autostart", "ascii-orbit.desktop")


def state_path():
    return os.path.join(os.path.dirname(config_path()), "ui.json")


def stats_path():
    base = os.environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache")
    return os.path.join(base, "ascii-orbit", "stats.json")


def find_bin():
    here = os.path.dirname(os.path.abspath(__file__))
    for c in (shutil.which("ascii-orbit"), os.path.expanduser("~/.local/bin/ascii-orbit"),
              os.path.join(here, "..", "target", "release", "ascii-orbit")):
        if c and os.access(c, os.X_OK):
            return c
    return None


def read_stats():
    """Live stats dict, or None when the wallpaper is not running."""
    import time
    try:
        with open(stats_path()) as f:
            s = json.load(f)
        os.kill(int(s["pid"]), 0)
        if time.time() - os.path.getmtime(stats_path()) > 15:
            return None
        return s
    except (OSError, ValueError, KeyError):
        return None


# ------------------------------------------------------------------------ UI

def main():
    try:
        import gi
        gi.require_version("Gtk", "4.0")
        gi.require_version("Adw", "1")
        from gi.repository import Adw, Gdk, Gio, GLib, Gtk
    except (ImportError, ValueError):
        sys.exit("ascii-orbit settings needs PyGObject with GTK 4 and libadwaita "
                 "(Ubuntu: sudo apt install python3-gi gir1.2-adw-1)")

    CSS = "".join(
        f".sw-{n.lower()} {{ background: linear-gradient(135deg, {c[0]}, {c[1]} 50%, {c[2]});"
        f" border-radius: 10px; border: 3px solid {c[3]}; min-width: 84px; min-height: 52px; }}\n"
        for n, _, c in PRESETS
    ) + ".swatch { padding: 6px; } .swatch:checked { background: alpha(@accent_bg_color, .25); }\n" \
        ".status-big { font-size: 1.6em; font-weight: 700; }\n"

    class Win(Adw.ApplicationWindow):
        def __init__(self, app):
            super().__init__(application=app, title="ascii-orbit Settings")
            self.cfg = load()
            self.loading = True
            self.pending = {}
            self.timer = 0
            self.binary = find_bin()
            self.widgets = {}      # key -> setter(value) to refresh UI from cfg
            ui = {}
            try:
                with open(state_path()) as f:
                    ui = json.load(f)
            except (OSError, ValueError):
                pass
            self.set_default_size(ui.get("w", 860), ui.get("h", 640))
            self.connect("close-request", self.on_close)

            self.toasts = Adw.ToastOverlay()
            self.stack = Gtk.Stack(transition_type=Gtk.StackTransitionType.CROSSFADE)
            pages = [
                ("look", "Look", "applications-graphics-symbolic", self.page_look()),
                ("motion", "Motion", "media-playback-start-symbolic", self.page_motion()),
                ("perf", "Performance", "utilities-system-monitor-symbolic", self.page_perf()),
                ("priv", "Privacy & Control", "security-high-symbolic", self.page_priv()),
            ]
            side = Gtk.ListBox(css_classes=["navigation-sidebar"])
            for name, label, icon, page in pages:
                self.stack.add_named(page, name)
                row = Gtk.ListBoxRow()
                row.name = name
                box = Gtk.Box(spacing=12, margin_top=10, margin_bottom=10,
                              margin_start=8, margin_end=8)
                box.append(Gtk.Image.new_from_icon_name(icon))
                box.append(Gtk.Label(label=label, xalign=0))
                row.set_child(box)
                side.append(row)
            side.connect("row-selected", lambda _l, r: r and (
                self.stack.set_visible_child_name(r.name),
                self.content.set_title(dict((p[0], p[1]) for p in pages)[r.name])))

            sb_head = Adw.HeaderBar()
            sb = Adw.ToolbarView(content=side)
            sb.add_top_bar(sb_head)
            self.content = Adw.NavigationPage(title="Look")
            cv = Adw.ToolbarView(content=self.stack)
            cv.add_top_bar(Adw.HeaderBar())
            self.content.set_child(cv)
            split = Adw.NavigationSplitView(
                sidebar=Adw.NavigationPage(title="ascii-orbit", child=sb), content=self.content)
            self.toasts.set_child(split)
            side.select_row(side.get_row_at_index(0))
            self.set_content(self.toasts)
            self.refresh_all()
            self.loading = False
            self.tick()
            GLib.timeout_add_seconds(2, self.tick)
            shot = os.environ.get("ASCII_ORBIT_SHOT")  # dev: save a PNG of the window, e.g. for README
            if shot:
                GLib.timeout_add(1500, lambda: (self.shoot(shot), False)[1])

        def shoot(self, path):
            pg = Gtk.WidgetPaintable.new(self)
            snap = Gtk.Snapshot()
            pg.snapshot(snap, self.get_width(), self.get_height())
            node = snap.to_node()
            tex = self.get_native().get_renderer().render_texture(node, None)
            tex.save_to_png(path)
            self.get_application().quit()

        # ----- plumbing
        def on_close(self, *_):
            try:
                os.makedirs(os.path.dirname(state_path()), exist_ok=True)
                with open(state_path(), "w") as f:
                    json.dump({"w": self.get_width(), "h": self.get_height()}, f)
            except OSError:
                pass
            return False

        def change(self, key, value):
            if self.loading:
                return
            self.cfg[key] = str(value)
            self.pending[key] = str(value)
            if self.timer:
                GLib.source_remove(self.timer)
            self.timer = GLib.timeout_add(250, self.flush)

        def flush(self):
            self.timer = 0
            try:
                save(self.pending)
            except OSError as e:
                self.toasts.add_toast(Adw.Toast(title=f"Could not save: {e}"))
                return False
            self.pending = {}
            ran = self.run("reload")
            self.toasts.add_toast(Adw.Toast(
                title="Applied" if ran and read_stats() else "Saved (wallpaper is not running)",
                timeout=1))
            return False

        def run(self, *args):
            if not self.binary:
                self.toasts.add_toast(Adw.Toast(title="ascii-orbit binary not found"))
                return False
            Gio.Subprocess.new([self.binary, *args], Gio.SubprocessFlags.STDOUT_SILENCE |
                               Gio.SubprocessFlags.STDERR_SILENCE)
            return True

        def refresh_all(self):
            was, self.loading = self.loading, True
            for setter in self.widgets.values():
                setter()
            self.loading = was

        # ----- row helpers
        def group(self, title, desc=""):
            g = Adw.PreferencesGroup(title=title, description=desc)
            return g

        def page(self, *groups):
            p = Adw.PreferencesPage()
            for g in groups:
                p.add(g)
            return p

        def scale(self, group, key, title, sub, step=0.05, digits=2):
            lo, hi = RANGES[key]
            row = Adw.ActionRow(title=title, subtitle=sub)
            s = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, lo, hi, step)
            s.set_size_request(220, -1)
            s.set_valign(Gtk.Align.CENTER)
            s.set_draw_value(True)
            s.set_digits(digits)
            s.update_property([Gtk.AccessibleProperty.LABEL], [title])
            s.connect("value-changed", lambda w: self.change(key, f"{w.get_value():.{digits}f}"))
            row.add_suffix(s)
            group.add(row)
            self.widgets[key] = lambda: s.set_value(float(self.cfg[key]))

        def spin(self, group, key, title, sub):
            lo, hi = RANGES[key]
            row = Adw.SpinRow.new_with_range(lo, hi, 1)
            row.set_title(title)
            row.set_subtitle(sub)
            row.connect("notify::value", lambda w, _p: self.change(key, int(w.get_value())))
            group.add(row)
            self.widgets[key] = lambda: row.set_value(float(self.cfg[key]))

        def switch(self, group, key, title, sub, on="on", off="off"):
            row = Adw.SwitchRow(title=title, subtitle=sub)
            row.connect("notify::active", lambda w, _p: self.change(key, on if w.get_active() else off))
            group.add(row)
            self.widgets[key] = lambda: row.set_active(self.cfg[key] == on)

        def combo(self, group, key, title, sub, options):
            vals = [o[0] for o in options]
            row = Adw.ComboRow(title=title, subtitle=sub, model=Gtk.StringList.new([o[1] for o in options]))
            row.connect("notify::selected", lambda w, _p: self.change(key, vals[w.get_selected()]))
            group.add(row)
            self.widgets[key] = lambda: row.set_selected(vals.index(self.cfg[key]) if self.cfg[key] in vals else 0)

        # ----- pages
        def page_look(self):
            g = self.group("Colour theme", "Pick a preset, or fine-tune the four colours below.")
            flow = Gtk.FlowBox(selection_mode=Gtk.SelectionMode.NONE, max_children_per_line=6,
                               min_children_per_line=2, column_spacing=6, row_spacing=6,
                               homogeneous=True)
            for name, sub, cols in PRESETS:
                b = Gtk.Button(css_classes=["flat", "swatch"], tooltip_text=f"{name}: {sub}")
                box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
                box.append(Gtk.Box(css_classes=[f"sw-{name.lower()}"], halign=Gtk.Align.CENTER))
                box.append(Gtk.Label(label=name))
                b.set_child(box)
                b.connect("clicked", lambda _b, c=cols: self.apply_preset(c))
                flow.append(b)
            g.add(flow)

            c = self.group("Custom colours")
            self.colour_btns = {}
            for key, title, sub in [
                ("planet_hi", "Planet highlight", "Lit side of the planet"),
                ("planet_mid", "Planet body", "Main surface colour"),
                ("planet_lo", "Planet shadow", "Dark side"),
                ("ring", "Ring", "The ring around the planet"),
            ]:
                row = Adw.ActionRow(title=title, subtitle=sub)
                btn = Gtk.ColorDialogButton(dialog=Gtk.ColorDialog(with_alpha=False), valign=Gtk.Align.CENTER)
                btn.connect("notify::rgba", lambda w, _p, k=key: self.on_colour(k, w))
                row.add_suffix(btn)
                c.add(row)
                self.colour_btns[key] = btn
                self.widgets[key] = lambda k=key: self.colour_btns[k].set_rgba(self.rgba(self.cfg[k]))
            self.switch(c, "color_drift", "Drifting colours", "Colours slowly circle the hue wheel")
            self.spin(c, "drift_minutes", "Drift cycle (minutes)", "Time for one full colour loop")

            sp = self.group("Space", "The scenery around the system.")
            self.scale(sp, "nebula", "Nebula", "Coloured haze in the deep sky")
            self.switch(sp, "orbit_lines", "Orbit lines", "Faint dotted orbits on the system plane")
            self.combo(sp, "labels", "World labels", "Name tags with live numbers",
                       [("auto", "When looked at or hovered"), ("always", "Always"), ("off", "Off")])

            e = self.group("Light")
            self.scale(e, "intensity", "Brightness", "Overall picture brightness")
            self.scale(e, "bloom", "Glow", "Soft halo around bright symbols")
            self.scale(e, "cursor", "Cursor effect", "Mouse glow, wake and ripple")
            return self.page(g, c, sp, e)

        def rgba(self, hexs):
            r = Gdk.RGBA()
            r.parse(hexs)
            return r

        def on_colour(self, key, w):
            c = w.get_rgba()
            self.change(key, "#%02x%02x%02x" % tuple(round(x * 255) for x in (c.red, c.green, c.blue)))

        def apply_preset(self, cols):
            for k, v in zip(COLOR_KEYS, cols):
                self.cfg[k] = v
                self.pending[k] = v
            self.refresh_all()
            self.pending.update(dict(zip(COLOR_KEYS, cols)))
            self.flush()

        def page_motion(self):
            g = self.group("Pace")
            row = Adw.ActionRow(title="Speed", subtitle="How fast everything moves")
            box = Gtk.Box(css_classes=["linked"], valign=Gtk.Align.CENTER)
            first = None
            self.speed_btns = []
            for label, v in (("Calm", 0.6), ("Normal", 1.0), ("Lively", 1.5)):
                b = Gtk.ToggleButton(label=label)
                if first:
                    b.set_group(first)
                first = first or b
                b.connect("toggled", lambda w, v=v: w.get_active() and self.change("speed", v))
                box.append(b)
                self.speed_btns.append((b, v))
            row.add_suffix(box)
            g.add(row)
            self.widgets["speed"] = lambda: [b.set_active(abs(float(self.cfg["speed"]) - v) < 0.01)
                                             for b, v in self.speed_btns]
            self.scale(g, "speed", "Fine speed", "Anywhere from 0.4x to 2x")
            self.scale(g, "spin", "Planet spin", "0 keeps the planet still")
            c = self.group("Camera", "A director films the system; move or scroll over the desktop to take over, "
                                     "click a world to fly to it.")
            self.combo(c, "camera", "Who holds the camera", "The director comes back 20 s after you stop",
                       [("director", "Director only"), ("both", "Director, until I steer"), ("manual", "Me only")])
            self.scale(c, "camera_speed", "Camera speed", "How fast the director glides and cuts between worlds")
            self.switch(c, "shot_titles", "Shot titles", "Name each camera shot as it starts")
            self.scale(c, "zoom_min", "Zoom out limit", "Below 1 pulls back toward the whole system")
            self.scale(c, "zoom_max", "Zoom in limit", "Above 1 flies in close")
            self.switch(c, "clicks", "Click shockwave", "Click empty space for a ripple (needs the input group)")
            return self.page(g, c)

        def page_perf(self):
            s = self.group("Status")
            self.st_row = Adw.ActionRow(title="Wallpaper", subtitle="Checking…")
            self.st_dot = Gtk.Label(css_classes=["status-big"])
            self.st_row.add_suffix(self.st_dot)
            self.st_cost = Adw.ActionRow(title="Cost", subtitle="-")
            self.st_war = Adw.ActionRow(title="Battlefield", subtitle="-")
            for r in (self.st_row, self.st_cost, self.st_war):
                s.add(r)
            f = self.group("Frame rate", "Lower values save CPU and battery.")
            self.spin(f, "fps", "Active", "Frames per second while the mouse moves")
            self.spin(f, "idle_fps", "Idle", "When the scene is calm and the mouse is still")
            self.spin(f, "battery_fps", "On battery", "Upper limit when unplugged")
            d = self.group("Displays")
            self.combo(d, "monitors", "Show on", "Which screens get the wallpaper",
                       [("all", "All monitors"), ("primary", "Primary monitor only")])
            self.combo(d, "console", "Status panel", "Small system panel",
                       [("off", "Off"), ("mini", "Compact"), ("full", "Full")])
            n = self.group("Panel positions", "Panels stay where you put them. Panels sharing a corner stack.")
            corners = [("top-left", "Top left"), ("top-right", "Top right"),
                       ("bottom-left", "Bottom left"), ("bottom-right", "Bottom right")]
            screens = [("auto", "Auto")] + [(str(i), f"Screen {i}") for i in
                                            range(1, Gdk.Display.get_default().get_monitors().get_n_items() + 1)]
            for key, title in (("map", "System map"), ("console", "Status panel"), ("report", "War report")):
                self.combo(n, f"{key}_corner", title, "Corner", corners)
                if len(screens) > 2:
                    self.combo(n, f"{key}_screen", f"{title} screen", "Screen 1 is the left-most", screens)
            return self.page(s, f, d, n)

        def page_priv(self):
            p = self.group("Privacy", "Useful when sharing your screen. Nothing ever leaves this computer.")
            self.combo(p, "privacy", "Hide details", "What the wallpaper may show",
                       [("off", "Show everything"), ("ips", "Mask remote IP addresses"),
                        ("full", "Also hide other users' process names")])
            c = self.group("Control")
            row = Adw.ActionRow(title="Wallpaper process", subtitle="Start, stop or restart it")
            box = Gtk.Box(spacing=6, valign=Gtk.Align.CENTER)
            for label, icon, fn in (
                ("Start", "media-playback-start-symbolic", lambda: self.run("on")),
                ("Stop", "media-playback-stop-symbolic", lambda: self.run("off")),
                ("Restart", "view-refresh-symbolic", self.restart),
            ):
                b = Gtk.Button(child=Adw.ButtonContent(label=label, icon_name=icon))
                b.connect("clicked", lambda _b, fn=fn: fn())
                box.append(b)
            row.add_suffix(box)
            c.add(row)
            self.auto = Adw.SwitchRow(title="Start with my session", subtitle="Launch automatically at login")
            self.auto.set_active(os.path.exists(autostart_path()))
            self.auto.connect("notify::active", lambda w, _p: self.run("autostart", "on" if w.get_active() else "off"))
            c.add(self.auto)
            m = self.group("Maintenance")
            op = Adw.ActionRow(title="Open config file", subtitle=config_path(), activatable=True)
            op.add_suffix(Gtk.Image.new_from_icon_name("document-edit-symbolic"))
            op.connect("activated", lambda _r: Gtk.show_uri(self, "file://" + config_path(), 0))
            m.add(op)
            rs = Adw.ActionRow(title="Reset to defaults", subtitle="Restore every setting above", activatable=True)
            rs.add_suffix(Gtk.Image.new_from_icon_name("edit-undo-symbolic"))
            rs.connect("activated", lambda _r: self.confirm_reset())
            m.add(rs)
            return self.page(p, c, m)

        def restart(self):
            self.run("off")
            GLib.timeout_add(1200, lambda: (self.run("on"), False)[1])

        def confirm_reset(self):
            d = Adw.AlertDialog(heading="Reset all settings?",
                                body="Every value returns to its default. Your comments in the file are kept.")
            d.add_response("cancel", "Cancel")
            d.add_response("reset", "Reset")
            d.set_response_appearance("reset", Adw.ResponseAppearance.DESTRUCTIVE)
            d.set_default_response("cancel")

            def done(_d, r):
                if r == "reset":
                    self.cfg = dict(DEFAULTS)
                    self.pending = dict(DEFAULTS)
                    self.refresh_all()
                    self.flush()
            d.connect("response", done)
            d.present(self)

        # ----- live status
        def tick(self):
            s = read_stats()
            if s:
                self.st_row.set_subtitle("Running")
                self.st_dot.set_label("●")
                self.st_cost.set_subtitle(
                    f"{s['fps']:.0f} fps · {s['self_cpu']:.1f}% CPU · {s['self_rss'] / 1048576:.0f} MB RAM")
                self.st_war.set_subtitle(
                    f"{s['phase'].capitalize()} · {s['hostiles']} hostile · {s['defenders']} defenders")
            else:
                self.st_row.set_subtitle("Not running")
                self.st_dot.set_label("○")
                self.st_cost.set_subtitle("-")
                self.st_war.set_subtitle("-")
            return True

    class App(Adw.Application):
        def __init__(self):
            super().__init__(application_id="io.github.rakibulx33.AsciiOrbit")

        def do_activate(self):
            prov = Gtk.CssProvider()
            prov.load_from_string(CSS)
            Gtk.StyleContext.add_provider_for_display(
                Gdk.Display.get_default(), prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
            (self.props.active_window or Win(self)).present()

    sys.exit(App().run(sys.argv[:1]))


if __name__ == "__main__":
    main()
