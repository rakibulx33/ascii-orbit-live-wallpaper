// ascii-orbit state broker: pointer, click targets and session state for the
// wallpaper process, on the session bus as local.AsciiOrbit.
//
// Pull for the pointer (zero work until asked), push (StateChanged) for
// fullscreen / lock / overview / idle so the wallpaper can sleep without polling.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const IFACE = `<node><interface name="local.AsciiOrbit">
  <method name="Pointer">
    <arg type="i" direction="out" name="x"/>
    <arg type="i" direction="out" name="y"/>
    <arg type="u" direction="out" name="mods"/>
  </method>
  <method name="State"><arg type="a{sv}" direction="out" name="state"/></method>
  <method name="OverDesktop">
    <arg type="i" direction="in" name="x"/>
    <arg type="i" direction="in" name="y"/>
    <arg type="b" direction="out" name="desktop"/>
  </method>
  <method name="Stack"><arg type="as" direction="out" name="windows"/></method>
  <signal name="StateChanged"><arg type="a{sv}" name="state"/></signal>
</interface></node>`;

const IDLE_MS = 5 * 60 * 1000;
const TYPE_NAMES = Object.fromEntries(Object.entries(Meta.WindowType).map(([k, v]) => [v, k]));

export default class AsciiOrbitBroker extends Extension {
    enable() {
        this._idle = false;
        this._lowerId = 0;
        this._sigs = [];
        this._impl = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._impl.export(Gio.DBus.session, '/local/AsciiOrbit');
        this._owner = Gio.bus_own_name_on_connection(
            Gio.DBus.session, 'local.AsciiOrbit', Gio.BusNameOwnerFlags.NONE, null, null);

        const on = (obj, sig, fn = () => this._emit()) => this._sigs.push([obj, obj.connect(sig, fn)]);
        on(global.display, 'in-fullscreen-changed');
        on(global.display, 'restacked', () => this._scheduleLower());
        on(Main.sessionMode, 'updated');
        on(Main.overview, 'showing');
        on(Main.overview, 'hidden');
        on(global.backend.get_monitor_manager(), 'monitors-changed');
        this._scheduleLower();

        this._idleMon = global.backend.get_core_idle_monitor();
        this._idleWatch = this._idleMon.add_idle_watch(IDLE_MS, () => {
            this._idle = true;
            this._emit();
            this._activeWatch = this._idleMon.add_user_active_watch(() => {
                this._activeWatch = 0;
                this._idle = false;
                this._emit();
            });
        });
    }

    disable() {
        for (const [obj, id] of this._sigs ?? [])
            obj.disconnect(id);
        this._sigs = [];
        if (this._lowerId) {
            GLib.source_remove(this._lowerId);
            this._lowerId = 0;
        }
        if (this._idleMon) {
            if (this._idleWatch)
                this._idleMon.remove_watch(this._idleWatch);
            if (this._activeWatch)
                this._idleMon.remove_watch(this._activeWatch);
        }
        this._idleMon = null;
        this._idleWatch = this._activeWatch = 0;
        if (this._owner)
            Gio.bus_unown_name(this._owner);
        this._owner = null;
        this._impl?.unexport();
        this._impl = null;
    }

    _locked() {
        return Main.sessionMode.isLocked || !!Main.screenShield?.locked;
    }

    _state() {
        const d = global.display;
        const fs = [];
        for (let i = 0; i < d.get_n_monitors(); i++)
            fs.push(d.get_monitor_in_fullscreen(i));
        return {
            fullscreen: new GLib.Variant('ab', fs),
            locked: new GLib.Variant('b', this._locked()),
            overview: new GLib.Variant('b', Main.overview.visible),
            idle: new GLib.Variant('b', this._idle),
        };
    }

    _scheduleLower() {
        if (this._lowerId)
            return;
        // Run after DING's PRIORITY_LOW restack idle so orbit stays at the very bottom.
        this._lowerId = GLib.idle_add(GLib.PRIORITY_LOW + 10, () => {
            this._lowerId = 0;
            this._keepBelowDing();
            return GLib.SOURCE_REMOVE;
        });
    }

    _keepBelowDing() {
        const actors = global.window_group.get_children().filter(a => a instanceof Meta.WindowActor);
        let orbitIdx = -1, orbitWin = null, minDingIdx = Infinity;
        for (let i = 0; i < actors.length; i++) {
            const w = actors[i].get_meta_window();
            if (/^(orbit\.py|ascii-orbit)$/i.test(w.get_wm_class() ?? '') || w.get_title() === 'ascii-orbit-wallpaper') {
                orbitIdx = i;
                orbitWin = w;
            } else if (w.customJS_ding !== undefined || /ding/i.test(w.get_wm_class() ?? '')) {
                minDingIdx = Math.min(minDingIdx, i);
            }
        }
        if (orbitWin && orbitIdx > minDingIdx)
            orbitWin.lower();
    }

    _emit() {
        this._impl?.emit_signal('StateChanged', new GLib.Variant('(a{sv})', [this._state()]));
    }

    // ------------------------------------------------------------ D-Bus
    Pointer() {
        const [x, y, mods] = global.get_pointer();
        return [x, y, mods];
    }

    State() {
        return this._state();
    }

    // Bare desktop = our wallpaper, DING's icon window or the background.
    // Panels, the dock, popups and app windows all answer false.
    OverDesktop(x, y) {
        if (this._locked() || Main.overview.visible)
            return false;
        let a = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, x, y);
        for (; a; a = a.get_parent()) {
            if (a instanceof Meta.WindowActor) {
                const w = a.get_meta_window();
                return w.get_window_type() === Meta.WindowType.DESKTOP ||
                    w.customJS_ding !== undefined || /ding/i.test(w.get_wm_class() ?? '');
            }
            if (a === Main.layoutManager._backgroundGroup || a instanceof Meta.BackgroundActor)
                return true;
            if (a === global.window_group)
                return true;
        }
        return false;
    }

    // Window actors bottom -> top: read window_group directly so DING isn't filtered out.
    Stack() {
        return global.window_group.get_children()
            .filter(a => a instanceof Meta.WindowActor)
            .map((a, i) => {
                const w = a.get_meta_window();
                const r = w.get_frame_rect();
                return `${i} ${TYPE_NAMES[w.get_window_type()] ?? w.get_window_type()} ` +
                    `class=${w.get_wm_class()} mon=${w.get_monitor()} ` +
                    `${r.x},${r.y} ${r.width}x${r.height}${w.is_fullscreen() ? ' FULLSCREEN' : ''}` +
                    `${w.customJS_ding !== undefined ? ' DING' : ''}` +
                    `${a.visible ? '' : ' hidden'}`;
            });
    }
}
