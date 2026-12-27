"""Ableton Live 12 ControlSurface bridge for synthexis (protocol 5).

Speaks the same F0 7D <7-bit ASCII JSON> F7 framing as the FL Studio device
script (plugin/fl/device_synthexis_bridge.py), reporting `"host": "ableton"`
so synthexis switches to Ableton mode, uses `"ableton:<class_name>"` for stock
device labels, and streams MIDI notes through `"synthexis notes"` + plugin output.
"""

import json
import time

PROTO = 5
PAGE_MAX = 4000
MAX_FRAME = 60000
GESTURE_IDLE_S = 0.35
INV_CHECK_S = 0.5
RETURN_TRACK_BASE = 1000
IDENTITY = (0x7D, 0x53, 0x58, 0x46, 0x4C, PROTO, 0, 0, 0)
SELF_NAME = "synthexis"

THIRD_PARTY_CLASSES = {
    "PluginDevice",
    "AuPluginDevice",
    "MxDeviceAudioEffect",
    "MxDeviceInstrument",
    "MxDeviceMidiEffect",
}


def _safe(fn, *args, default=None):
    try:
        return fn(*args)
    except Exception:
        return default


def _size(obj):
    return len(json.dumps(obj, separators=(",", ":"))) + 1


def _budget(cmd):
    try:
        b = int(cmd.get("budget", PAGE_MAX))
    except Exception:
        b = PAGE_MAX
    return max(1000, min(PAGE_MAX, b))


def _is_self(name):
    n = (name or "").strip().lower()
    return n == SELF_NAME or n.startswith(SELF_NAME + " ") or n.startswith(SELF_NAME + "(")


def _is_instrument(device):
    try:
        return int(getattr(device, "type", 0)) == 1
    except Exception:
        return False


def _device_lookup(device):
    cls = str(getattr(device, "class_name", "") or "")
    name = str(getattr(device, "name", "") or "")
    if cls and cls not in THIRD_PARTY_CLASSES:
        return "ableton:" + cls
    return name


def _param_name(device, param):
    cls = str(getattr(device, "class_name", "") or "")
    if cls and cls not in THIRD_PARTY_CLASSES:
        orig = getattr(param, "original_name", None)
        if orig:
            return str(orig)
    return str(getattr(param, "name", "") or "")


def _iter_devices(container):
    """Yields every device in `container`, descending into rack chains."""
    for dev in list(getattr(container, "devices", ()) or ()):
        yield dev
        if getattr(dev, "can_have_chains", False):
            for chain in list(getattr(dev, "chains", ()) or ()):
                yield from _iter_devices(chain)


class SynthexisBridge:
    """Minimal Live 12 ControlSurface implementing protocol 5."""

    def __init__(self, c_instance):
        self._c_instance = c_instance
        self._inv_hash = None
        self._inv_dirty = True
        self._last_inv_check = 0.0
        self._last_focus = None
        self._gestures = {}  # (track_id, slot, param_idx) -> (param, last_ts)
        self._track_subs = []  # (obj, rem_name, cb)
        self._song_subs = []
        self._rx_buf = bytearray()
        self._install_song_listeners()
        self._rebuild_track_listeners()
        self._last_focus = self._focus()
        self._send({"ev": "hello", "proto": PROTO, "host": "ableton"})

    def _song(self):
        return self._c_instance.song()

    def _log(self, msg):
        fn = getattr(self._c_instance, "log_message", None)
        if fn:
            _safe(fn, "synthexis: " + str(msg))

    def _send(self, msg):
        data = json.dumps(msg, separators=(",", ":")).encode("ascii", errors="backslashreplace")
        if len(data) + 3 > MAX_FRAME:
            data = json.dumps(
                {"id": msg.get("id"), "error": "reply too large", "bytes": len(data) + 3},
                separators=(",", ":"),
            ).encode("ascii")
        frame = (0xF0, 0x7D) + tuple(data) + (0xF7,)
        _safe(self._c_instance.send_midi, frame)

    def _send_raw(self, raw_tuple):
        _safe(self._c_instance.send_midi, tuple(raw_tuple))

    # --- Ableton ControlSurface hooks ---------------------------------------

    def disconnect(self):
        self._end_all_gestures()
        self._remove_listeners(self._track_subs)
        self._remove_listeners(self._song_subs)

    def refresh_state(self):
        self._inv_dirty = True
        self._send({"ev": "hello", "proto": PROTO, "host": "ableton"})

    def port_settings_changed(self):
        self._inv_dirty = True
        self._rebuild_track_listeners()
        self._send({"ev": "hello", "proto": PROTO, "host": "ableton"})

    def build_midi_map(self, midi_map_handle):
        return None

    def can_lock_to_devices(self):
        return False

    def lock_to_device(self, device):
        return None

    def unlock_from_device(self, device):
        return None

    def toggle_lock(self):
        return None

    def supports_pad_translation(self):
        return False

    def suggest_input_port(self):
        return "synthexis"

    def suggest_output_port(self):
        return "synthexis"

    def suggest_map_mode(self, cc_no, channel):
        return 0

    def suggest_needs_takeover(self):
        return False

    def connect_script_instances(self, instantiated_scripts):
        return None

    def request_rebuild_midi_map(self):
        _safe(self._c_instance.request_rebuild_midi_map)

    def update_display(self):
        now = time.monotonic()
        self._expire_gestures(now)
        if self._inv_dirty and now - self._last_inv_check >= INV_CHECK_S:
            self._last_inv_check = now
            old = self._inv_hash
            new_h = self._compute_inv_hash()
            if new_h != old:
                self._send({"ev": "inv", "h": new_h})

    # --- Listeners ----------------------------------------------------------

    def _add_listener(self, bucket, obj, add_name, rem_name, cb):
        adder = getattr(obj, add_name, None)
        if adder:
            try:
                adder(cb)
                bucket.append((obj, rem_name, cb))
            except Exception:
                pass

    def _remove_listeners(self, bucket):
        for obj, rem_name, cb in bucket:
            rem = getattr(obj, rem_name, None)
            if rem:
                _safe(rem, cb)
        bucket.clear()

    def _install_song_listeners(self):
        song = self._song()
        if song is None:
            return
        self._add_listener(self._song_subs, song, "add_tracks_listener", "remove_tracks_listener", self._on_tracks_changed)
        self._add_listener(
            self._song_subs,
            song,
            "add_return_tracks_listener",
            "remove_return_tracks_listener",
            self._on_tracks_changed,
        )
        view = getattr(song, "view", None)
        if view is not None:
            self._add_listener(
                self._song_subs,
                view,
                "add_selected_track_listener",
                "remove_selected_track_listener",
                self._on_focus_event,
            )
        self._add_listener(
            self._song_subs,
            song,
            "add_appointed_device_listener",
            "remove_appointed_device_listener",
            self._on_focus_event,
        )

    def _add_device_listeners(self, container):
        for dev in list(getattr(container, "devices", ()) or ()):
            if getattr(dev, "can_have_chains", False):
                self._add_listener(self._track_subs, dev, "add_chains_listener", "remove_chains_listener", self._on_devices_changed)
                self._add_listener(self._track_subs, dev, "add_name_listener", "remove_name_listener", self._on_devices_changed)
                for chain in list(getattr(dev, "chains", ()) or ()):
                    self._add_listener(self._track_subs, chain, "add_devices_listener", "remove_devices_listener", self._on_devices_changed)
                    self._add_device_listeners(chain)

    def _rebuild_track_listeners(self):
        self._remove_listeners(self._track_subs)
        for _tid, track in self._tracks():
            self._add_listener(self._track_subs, track, "add_devices_listener", "remove_devices_listener", self._on_devices_changed)
            self._add_listener(self._track_subs, track, "add_name_listener", "remove_name_listener", self._on_devices_changed)
            self._add_device_listeners(track)
            tview = getattr(track, "view", None)
            if tview is not None:
                self._add_listener(
                    self._track_subs,
                    tview,
                    "add_selected_device_listener",
                    "remove_selected_device_listener",
                    self._on_focus_event,
                )

    def _on_tracks_changed(self):
        self._inv_dirty = True
        self._rebuild_track_listeners()
        self._on_focus_event()

    def _on_devices_changed(self):
        self._inv_dirty = True
        self._rebuild_track_listeners()
        self._on_focus_event()

    def _on_focus_event(self):
        f = self._focus()
        if f != self._last_focus:
            self._last_focus = f
            ev = dict(f)
            ev["ev"] = "focus"
            self._send(ev)

    # --- Tracks & inventory -------------------------------------------------

    def _tracks(self):
        song = self._song()
        if song is None:
            return []
        out = []
        master = getattr(song, "master_track", None)
        if master is not None:
            out.append((0, master))
        for i, t in enumerate(list(getattr(song, "tracks", ()) or ()), start=1):
            out.append((i, t))
        for i, t in enumerate(list(getattr(song, "return_tracks", ()) or ()), start=RETURN_TRACK_BASE):
            out.append((i, t))
        return out

    def _track_name(self, track_id, track):
        if track_id == 0:
            return "Master"
        return str(getattr(track, "name", "") or f"Track {track_id}")

    def _inventory(self):
        rows = []
        for tid, track in self._tracks():
            tname = self._track_name(tid, track)
            has_instrument = False
            for slot, dev in enumerate(_iter_devices(track)):
                name = str(getattr(dev, "name", "") or "")
                if not name or _is_self(name):
                    continue
                lookup = _device_lookup(dev)
                if _is_instrument(dev) and not has_instrument:
                    has_instrument = True
                    rows.append(["gen", tid, name, "", tname, tid, tname, lookup])
                else:
                    rows.append(["fx", tid, slot, name, "", tname, lookup])
            if tid > 0 and tid < RETURN_TRACK_BASE and getattr(track, "has_midi_input", False) and not has_instrument:
                rows.append(["ch", tid, tname, tid, tname])
        return rows

    def _compute_inv_hash(self):
        self._inv_dirty = False
        self._inv_hash = hash(json.dumps(self._inventory(), separators=(",", ":"))) & 0x7FFFFFFF
        return self._inv_hash

    def _inv_hash_cached(self):
        if self._inv_dirty or self._inv_hash is None:
            return self._compute_inv_hash()
        return self._inv_hash

    def _page(self, rows, start, budget):
        out, used, i = [], 80, start
        while i < len(rows):
            n = _size(rows[i])
            if out and used + n > budget:
                break
            out.append(rows[i])
            used += n
            i += 1
        return out, (i if i < len(rows) else None)

    def _find_device(self, track_id, slot):
        for tid, track in self._tracks():
            if tid != track_id:
                continue
            devs = list(_iter_devices(track))
            if slot == -1:
                for dev in devs:
                    if _is_instrument(dev) and not _is_self(getattr(dev, "name", "")):
                        return dev
                return None
            if 0 <= slot < len(devs):
                return devs[slot]
            return None
        return None

    def _focus(self):
        song = self._song()
        if song is None:
            return {"fx": None, "ch": None, "plugin": ""}
        view = getattr(song, "view", None)
        sel_track = getattr(view, "selected_track", None) if view is not None else None
        sel_dev = None
        if sel_track is not None:
            tview = getattr(sel_track, "view", None)
            if tview is not None:
                sel_dev = getattr(tview, "selected_device", None)
        if sel_dev is None:
            sel_dev = getattr(song, "appointed_device", None)
        if sel_dev is None:
            return {"fx": None, "ch": None, "plugin": ""}
        name = str(getattr(sel_dev, "name", "") or "")
        if not name or _is_self(name):
            return {"fx": None, "ch": None, "plugin": ""}
        for tid, track in self._tracks():
            seen_inst = False
            for slot, dev in enumerate(_iter_devices(track)):
                dname = str(getattr(dev, "name", "") or "")
                is_first_inst = _is_instrument(dev) and not _is_self(dname) and not seen_inst
                if is_first_inst:
                    seen_inst = True
                # Boost.Python returns distinct wrapper objects across property
                # accesses, so compare with == rather than `is`.
                if dev == sel_dev:
                    if is_first_inst:
                        return {"fx": None, "ch": tid, "plugin": name}
                    return {"fx": [tid, slot], "ch": None, "plugin": name}
        return {"fx": None, "ch": None, "plugin": ""}

    # --- Gestures -----------------------------------------------------------

    def _write_param(self, key, param, v):
        if not getattr(param, "is_enabled", True):
            return {"error": "parameter disabled"}
        lo = float(getattr(param, "min", 0.0))
        hi = float(getattr(param, "max", 1.0))
        val = lo + max(0.0, min(1.0, float(v))) * (hi - lo)
        if getattr(param, "is_quantized", False):
            val = max(lo, min(hi, float(round(val))))
        now = time.monotonic()
        started = key not in self._gestures
        if started:
            begin = getattr(param, "begin_gesture", None)
            if begin:
                _safe(begin)
        try:
            param.value = val
        except Exception as e:
            if started:
                end = getattr(param, "end_gesture", None)
                if end:
                    _safe(end)
            return {"error": str(e)}
        self._gestures[key] = (param, now)
        return {"ok": True}

    def _expire_gestures(self, now):
        expired = [k for k, (_p, ts) in self._gestures.items() if now - ts >= GESTURE_IDLE_S]
        for k in expired:
            param, _ts = self._gestures.pop(k)
            end = getattr(param, "end_gesture", None)
            if end:
                _safe(end)

    def _end_all_gestures(self):
        for param, _ts in list(self._gestures.values()):
            end = getattr(param, "end_gesture", None)
            if end:
                _safe(end)
        self._gestures.clear()

    # --- Protocol 5 handling ------------------------------------------------

    def _handle(self, cmd):
        op = cmd.get("cmd")
        if op == "ping":
            return {"proto": PROTO, "host": "ableton", "h": self._inv_hash_cached()}
        if op == "inv":
            rows = self._inventory()
            self._inv_hash = hash(json.dumps(rows, separators=(",", ":"))) & 0x7FFFFFFF
            self._inv_dirty = False
            page, nxt = self._page(rows, int(cmd.get("start", 0)), _budget(cmd))
            return {"rows": page, "next": nxt, "h": self._inv_hash}
        if op == "plist":
            index = int(cmd["index"])
            slot = int(cmd.get("slot", -1))
            dev = self._find_device(index, slot)
            if dev is None:
                return {"error": "device not found"}
            params = list(getattr(dev, "parameters", ()) or ())
            budget = _budget(cmd)
            out, used, p = [], 80, int(cmd.get("start", 0))
            while p < len(params):
                name = _param_name(dev, params[p])
                if name:
                    n = _size([p, name])
                    if out and used + n > budget:
                        break
                    out.append([p, name])
                    used += n
                p += 1
            return {"p": out, "next": p if p < len(params) else None, "plugin": str(getattr(dev, "name", "") or "")}
        if op == "focus":
            return self._focus()
        if op == "rec":
            i = int(cmd["i"])
            v = float(cmd["v"])
            if "fx" in cmd:
                tid, slot = int(cmd["fx"][0]), int(cmd["fx"][1])
            else:
                tid, slot = int(cmd["ch"]), -1
            dev = self._find_device(tid, slot)
            if dev is None:
                return {"error": "device not found"}
            if str(getattr(dev, "name", "") or "") != cmd.get("p"):
                return {"error": "another plugin in that slot"}
            params = list(getattr(dev, "parameters", ()) or ())
            if not (0 <= i < len(params)):
                return {"error": "parameter out of range"}
            return self._write_param((tid, slot, i), params[i], v)
        if op in ("nmap", "note", "notes", "alloff"):
            return {"ok": True}
        return {"error": "unknown cmd " + str(op)}

    def receive_midi_chunk(self, midi_chunk):
        for msg in midi_chunk:
            self.receive_midi(msg)

    def receive_midi(self, midi_bytes):
        data = bytes(midi_bytes)
        if not data:
            return
        # Fast path for a complete single-packet SysEx frame.
        if not self._rx_buf and data[0] == 0xF0 and data[-1] == 0xF7:
            self._on_sysex(data)
            return
        for b in data:
            if b == 0xF0:
                self._rx_buf.clear()
                self._rx_buf.append(b)
            elif self._rx_buf:
                if len(self._rx_buf) >= MAX_FRAME:
                    self._rx_buf.clear()
                    continue
                self._rx_buf.append(b)
                if b == 0xF7:
                    frame = bytes(self._rx_buf)
                    self._rx_buf.clear()
                    self._on_sysex(frame)

    def _on_sysex(self, data):
        if len(data) == 6 and data[0] == 0xF0 and data[1] == 0x7E and data[3] == 0x06 and data[4] == 0x01 and data[5] == 0xF7:
            self._send_raw((0xF0, 0x7E, 0x7F, 0x06, 0x02) + IDENTITY + (0xF7,))
            return
        if len(data) < 3 or data[0] != 0xF0 or data[1] != 0x7D or data[-1] != 0xF7:
            return
        try:
            cmd = json.loads(bytes(data[2:-1]).decode("ascii"))
        except Exception:
            return
        rid = cmd.get("id")
        try:
            res = self._handle(cmd)
        except Exception as e:
            res = {"error": str(e)}
        if rid is None and cmd.get("cmd") in ("rec", "note", "notes"):
            return
        res["id"] = rid
        self._send(res)
