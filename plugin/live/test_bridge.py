import importlib.util
import json
import sys
import time
from pathlib import Path

_BRIDGE_PATH = Path(__file__).resolve().parent / "synthexis_bridge" / "bridge.py"
_SPEC = importlib.util.spec_from_file_location("synthexis_bridge_mod", _BRIDGE_PATH)
_MOD = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(_MOD)
MAX_FRAME = _MOD.MAX_FRAME
SynthexisBridge = _MOD.SynthexisBridge


class FakeParam:
    def __init__(self, name, original_name=None, min_v=0.0, max_v=1.0, quantized=False, enabled=True):
        self.name = name
        self.original_name = original_name or name
        self.min = min_v
        self.max = max_v
        self.is_quantized = quantized
        self.is_enabled = enabled
        self.value = min_v
        self.begins = 0
        self.ends = 0

    def begin_gesture(self):
        self.begins += 1

    def end_gesture(self):
        self.ends += 1


class FakeChain:
    def __init__(self, devices):
        self.devices = devices


class FakeDevice:
    def __init__(self, name, class_name, dev_type=2, params=(), chains=()):
        self.name = name
        self.class_name = class_name
        self.type = dev_type  # 1 = instrument, 2 = audio effect
        self.parameters = list(params)
        self.chains = list(chains)
        self.can_have_chains = bool(chains)


class FakeView:
    def __init__(self):
        self.selected_track = None
        self.selected_device = None
        self._listeners = []

    def add_selected_track_listener(self, cb):
        self._listeners.append(cb)

    def remove_selected_track_listener(self, cb):
        self._listeners.remove(cb)

    def add_selected_device_listener(self, cb):
        self._listeners.append(cb)

    def remove_selected_device_listener(self, cb):
        self._listeners.remove(cb)


class FakeTrack:
    def __init__(self, name, devices=(), has_midi_input=False):
        self.name = name
        self.devices = list(devices)
        self.has_midi_input = has_midi_input
        self.view = FakeView()
        self._listeners = []

    def add_devices_listener(self, cb):
        self._listeners.append(cb)

    def remove_devices_listener(self, cb):
        self._listeners.remove(cb)


class FakeSong:
    def __init__(self, master, tracks, returns):
        self.master_track = master
        self.tracks = tracks
        self.return_tracks = returns
        self.view = FakeView()
        self.appointed_device = None
        self._listeners = []

    def add_tracks_listener(self, cb):
        self._listeners.append(cb)

    def remove_tracks_listener(self, cb):
        self._listeners.remove(cb)

    def add_return_tracks_listener(self, cb):
        self._listeners.append(cb)

    def remove_return_tracks_listener(self, cb):
        self._listeners.remove(cb)

    def add_appointed_device_listener(self, cb):
        self._listeners.append(cb)

    def remove_appointed_device_listener(self, cb):
        self._listeners.remove(cb)


class FakeCInstance:
    def __init__(self, song):
        self._song = song
        self.sent = []
        self.logs = []

    def song(self):
        return self._song

    def send_midi(self, frame):
        self.sent.append(tuple(frame))

    def log_message(self, msg):
        self.logs.append(msg)

    def request_rebuild_midi_map(self):
        pass


def send_cmd(bridge, ci, cmd):
    ci.sent.clear()
    payload = json.dumps(cmd, separators=(",", ":")).encode("ascii")
    bridge.receive_midi((0xF0, 0x7D) + tuple(payload) + (0xF7,))
    if not ci.sent:
        return None
    raw = ci.sent[-1]
    assert raw[0] == 0xF0 and raw[1] == 0x7D and raw[-1] == 0xF7
    return json.loads(bytes(raw[2:-1]).decode("ascii"))


def make_fixture():
    af_freq = FakeParam("Cutoff (Custom)", original_name="Frequency", min_v=20.0, max_v=20000.0)
    af_mode = FakeParam("Filter Type", original_name="Filter Type", min_v=0.0, max_v=4.0, quantized=True)
    autofilter = FakeDevice("Auto Filter", "AutoFilter2", dev_type=2, params=[af_freq, af_mode])
    serum = FakeDevice("Serum 2", "PluginDevice", dev_type=1, params=[FakeParam("Filter 1 Freq", "Param 1")])
    nested_rev = FakeDevice("Reverb", "Reverb", dev_type=2, params=[FakeParam("Decay", "Decay Time")])
    rack = FakeDevice("Audio Effect Rack", "AudioEffectGroupDevice", dev_type=2, params=[], chains=[FakeChain([nested_rev])])
    synth_plugin = FakeDevice("synthexis", "PluginDevice", dev_type=1, params=[])

    master = FakeTrack("Master", devices=[autofilter])
    t1 = FakeTrack("Lead", devices=[synth_plugin, serum, rack], has_midi_input=True)
    t2 = FakeTrack("Chords", devices=[], has_midi_input=True)
    ret = FakeTrack("A-Reverb", devices=[FakeDevice("Reverb", "Reverb", dev_type=2, params=[FakeParam("Decay", "Decay Time")])])

    song = FakeSong(master, [t1, t2], [ret])
    song.view.selected_track = t1
    t1.view.selected_device = serum
    ci = FakeCInstance(song)
    br = SynthexisBridge(ci)
    return br, ci, song, autofilter, serum, af_freq, af_mode


def test_hello_and_ping():
    br, ci, *_ = make_fixture()
    hello = json.loads(bytes(ci.sent[0][2:-1]).decode("ascii"))
    assert hello == {"ev": "hello", "proto": 5, "host": "ableton"}
    res = send_cmd(br, ci, {"id": 1, "cmd": "ping"})
    assert res["id"] == 1
    assert res["proto"] == 5
    assert res["host"] == "ableton"
    assert isinstance(res["h"], int)


def test_inventory_walks_tracks_returns_and_rack_chains():
    br, ci, *_ = make_fixture()
    res = send_cmd(br, ci, {"id": 2, "cmd": "inv", "start": 0, "budget": 16000})
    rows = res["rows"]
    # synthexis is excluded
    assert not any(len(r) > 2 and str(r[2]).lower() == "synthexis" for r in rows)
    # Master Auto Filter with ableton:AutoFilter2 lookup
    assert ["fx", 0, 0, "Auto Filter", "", "Master", "ableton:AutoFilter2"] in rows
    # Serum 2 keeps plugin name as lookup
    assert ["gen", 1, "Serum 2", "", "Lead", 1, "Lead", "Serum 2"] in rows
    # Nested rack Reverb appears on track 1
    assert any(r[0] == "fx" and r[1] == 1 and r[3] == "Reverb" and r[6] == "ableton:Reverb" for r in rows)
    # Empty MIDI track produces a "ch" row
    assert ["ch", 2, "Chords", 2, "Chords"] in rows
    # Return track uses track_id >= 1000
    assert ["fx", 1000, 0, "Reverb", "", "A-Reverb", "ableton:Reverb"] in rows


def test_plist_uses_original_name_for_stock_and_name_for_plugins():
    br, ci, *_ = make_fixture()
    stock = send_cmd(br, ci, {"id": 3, "cmd": "plist", "index": 0, "slot": 0, "start": 0, "budget": 16000})
    assert stock["p"] == [[0, "Frequency"], [1, "Filter Type"]]
    third = send_cmd(br, ci, {"id": 4, "cmd": "plist", "index": 1, "slot": -1, "start": 0, "budget": 16000})
    assert third["p"] == [[0, "Filter 1 Freq"]]


def test_focus_skips_synthexis():
    br, ci, song, autofilter, serum, *_ = make_fixture()
    f = send_cmd(br, ci, {"id": 5, "cmd": "focus"})
    assert f == {"id": 5, "fx": None, "ch": 1, "plugin": "Serum 2"}
    song.view.selected_track = song.master_track
    song.master_track.view.selected_device = autofilter
    f2 = send_cmd(br, ci, {"id": 6, "cmd": "focus"})
    assert f2 == {"id": 6, "fx": [0, 0], "ch": None, "plugin": "Auto Filter"}


def test_rec_scales_quantizes_and_manages_gestures():
    br, ci, _song, _af, _serum, af_freq, af_mode = make_fixture()
    # Fire-and-forget rec sends no reply
    assert send_cmd(br, ci, {"cmd": "rec", "p": "Auto Filter", "fx": [0, 0], "i": 0, "v": 0.5}) is None
    assert abs(af_freq.value - 10010.0) < 1e-3
    assert af_freq.begins == 1
    assert af_freq.ends == 0
    # Second write reuses open gesture
    send_cmd(br, ci, {"cmd": "rec", "p": "Auto Filter", "fx": [0, 0], "i": 0, "v": 1.0})
    assert af_freq.begins == 1
    # Quantized parameter rounds properly
    send_cmd(br, ci, {"cmd": "rec", "p": "Auto Filter", "fx": [0, 0], "i": 1, "v": 0.62})
    assert af_mode.value == 2.0
    # Wrong plugin rejected
    err = send_cmd(br, ci, {"id": 7, "cmd": "rec", "p": "Wrong", "fx": [0, 0], "i": 0, "v": 0.0})
    assert "error" in err
    # Expire gesture
    br._expire_gestures(time.monotonic() + 1.0)
    assert af_freq.ends == 1
    assert af_mode.ends == 1


def test_oversized_frame_is_rejected_safely():
    br, ci, *_ = make_fixture()
    ci.sent.clear()
    br._send({"id": 99, "blob": "x" * (MAX_FRAME + 1000)})
    res = json.loads(bytes(ci.sent[-1][2:-1]).decode("ascii"))
    assert res["id"] == 99
    assert res["error"] == "reply too large"
