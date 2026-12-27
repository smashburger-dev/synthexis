//! Real macOS CoreMIDI end-to-end test for Ableton Live 12:
//! Rust `fl::bridge()` <-> CoreMIDI virtual ports <-> live Python `SynthexisBridge`
//! (multi-track inventory, Boost.Python `==` focus, `original_name` plist,
//! cross-channel parameter write + gesture begin/end, and MIDI notes).

#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coremidi::{Client, Destinations, PacketBuffer, PacketList, Sources};
use crossbeam_channel::unbounded;
use parking_lot::Mutex;
use synthexis::fl::{self, At, Link};
use synthexis::host::Host;
use synthexis::midi;

const PY_HOST: &str = r#"
import importlib.util, json, sys, time
spec = importlib.util.spec_from_file_location("sx_bridge", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

class Param:
    def __init__(self, name, orig=None, lo=0.0, hi=1.0, q=False):
        self.name = name
        self.original_name = orig or name
        self.min = lo
        self.max = hi
        self.is_quantized = q
        self.is_enabled = True
        self.value = lo
        self.begins = 0
        self.ends = 0
    def begin_gesture(self): self.begins += 1
    def end_gesture(self): self.ends += 1

class Chain:
    def __init__(self, devs): self.devices = list(devs)
    def add_devices_listener(self, cb): pass
    def remove_devices_listener(self, cb): pass

class Dev:
    def __init__(self, did, name, cls, dtype=2, params=(), chains=()):
        self.did = did
        self.name = name
        self.class_name = cls
        self.type = dtype
        self.parameters = list(params)
        self.chains = list(chains)
        self.can_have_chains = bool(chains)
    def __eq__(self, o): return isinstance(o, Dev) and self.did == o.did
    def add_chains_listener(self, cb): pass
    def remove_chains_listener(self, cb): pass
    def add_name_listener(self, cb): pass
    def remove_name_listener(self, cb): pass

class View:
    def __init__(self):
        self.selected_track = None
        self.selected_device = None
    def add_selected_track_listener(self, cb): pass
    def remove_selected_track_listener(self, cb): pass
    def add_selected_device_listener(self, cb): pass
    def remove_selected_device_listener(self, cb): pass

class Track:
    def __init__(self, name, devs=(), has_midi=False):
        self.name = name
        self.devices = list(devs)
        self.has_midi_input = has_midi
        self.view = View()
    def add_devices_listener(self, cb): pass
    def remove_devices_listener(self, cb): pass
    def add_name_listener(self, cb): pass
    def remove_name_listener(self, cb): pass

class Song:
    def __init__(self, m, ts, rs):
        self.master_track = m
        self.tracks = ts
        self.return_tracks = rs
        self.view = View()
        self.appointed_device = None
    def add_tracks_listener(self, cb): pass
    def remove_tracks_listener(self, cb): pass
    def add_return_tracks_listener(self, cb): pass
    def remove_return_tracks_listener(self, cb): pass
    def add_appointed_device_listener(self, cb): pass
    def remove_appointed_device_listener(self, cb): pass

def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

class CI:
    def __init__(self, song): self._song = song
    def song(self): return self._song
    def send_midi(self, frame): out({"ev": "midi", "bytes": list(frame)})
    def log_message(self, msg): pass
    def request_rebuild_midi_map(self): pass

af = Dev(1, "Auto Filter", "AutoFilter2", 2, [Param("Cutoff Custom", "Frequency", 20.0, 20000.0), Param("Mode", "Filter Type", 0.0, 4.0, True)])
s_p0 = Param("Filter 1 Cutoff", "Param 1", 0.0, 1.0)
serum = Dev(2, "Serum 2", "PluginDevice", 1, [s_p0])
rack_rev = Dev(3, "Reverb", "Reverb", 2, [Param("Decay", "Decay Time")])
rack = Dev(4, "FX Rack", "AudioEffectGroupDevice", 2, [], [Chain([rack_rev])])
self_dev = Dev(5, "synthexis (VST3)", "PluginDevice", 1, [])
ret_rev = Dev(6, "Reverb", "Reverb", 2, [Param("Decay", "Decay Time")])

master = Track("Master", [af])
t1 = Track("Lead", [self_dev, serum, rack], True)
t2 = Track("Chords", [], True)
ret = Track("A-Reverb", [ret_rev])
song = Song(master, [t1, t2], [ret])
song.view.selected_track = t1
t1.view.selected_device = Dev(2, "Serum 2", "PluginDevice", 1)  # distinct wrapper matching via ==

br = mod.SynthexisBridge(CI(song))

for line in sys.stdin:
    msg = json.loads(line)
    op = msg.get("op")
    if op == "midi":
        br.receive_midi(bytes(msg["bytes"]))
    elif op == "focus_master":
        song.view.selected_track = master
        master.view.selected_device = Dev(1, "Auto Filter", "AutoFilter2", 2)
        br._on_focus_event()
    elif op == "expire":
        br._expire_gestures(time.monotonic() + 2.0)
        out({"ev": "state", "serum_val": s_p0.value, "begins": s_p0.begins, "ends": s_p0.ends})
    elif op == "state":
        out({"ev": "state", "serum_val": s_p0.value, "begins": s_p0.begins, "ends": s_p0.ends})
    elif op == "quit":
        break
"#;

fn find_source(name: &str) -> Option<coremidi::Source> {
    Sources.into_iter().find(|s| s.name().as_deref() == Some(name))
}

fn find_dest(name: &str) -> Option<coremidi::Destination> {
    Destinations.into_iter().find(|d| d.name().as_deref() == Some(name))
}

#[test]
fn ableton_live_12_full_coremidi_e2e() {
    let port_name = format!("synthexis-live-e2e-{}", std::process::id());
    std::env::set_var("SYNTHEXIS_HOST", "ableton");
    std::env::set_var("SYNTHEXIS_FL_PORTS", &port_name);

    let bridge_py = Path::new(env!("CARGO_MANIFEST_DIR")).join("../live/synthexis_bridge/bridge.py");
    let mut child = Command::new("python3")
        .args(["-c", PY_HOST, bridge_py.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn python SynthexisBridge");

    let py_in = Arc::new(Mutex::new(child.stdin.take().unwrap()));
    let py_out = BufReader::new(child.stdout.take().unwrap());

    // Start synthexis bridge in Ableton mode and wait for real CoreMIDI ports
    let b = fl::bridge();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && (find_source(&port_name).is_none() || find_dest(&port_name).is_none() || find_source("synthexis notes").is_none()) {
        std::thread::sleep(Duration::from_millis(25));
    }
    let src = find_source(&port_name).expect("bridge virtual source");
    let dst = find_dest(&port_name).expect("bridge virtual destination");
    let notes_src = find_source("synthexis notes").expect("synthexis notes source");

    let client = Client::new("ableton-e2e-harness").expect("coremidi client");
    let out_port = client.output_port("to-bridge").expect("output port");

    // Forward CoreMIDI bytes from bridge -> Python SynthexisBridge
    let py_in_rx = Arc::clone(&py_in);
    let mut sysex_buf: Vec<u8> = Vec::new();
    let in_port = client
        .input_port("from-bridge", move |list: &PacketList| {
            for p in list.iter() {
                sysex_buf.extend_from_slice(p.data());
                while let Some(start) = sysex_buf.iter().position(|&x| x == 0xF0) {
                    sysex_buf.drain(..start);
                    let Some(end) = sysex_buf.iter().position(|&x| x == 0xF7) else { break };
                    let frame: Vec<u8> = sysex_buf.drain(..=end).collect();
                    let line = serde_json::json!({"op": "midi", "bytes": frame}).to_string() + "\n";
                    let _ = py_in_rx.lock().write_all(line.as_bytes());
                }
            }
        })
        .expect("input port");
    in_port.connect_source(&src).expect("connect bridge source");

    // Capture real MIDI notes from "synthexis notes"
    let (note_tx, note_rx) = unbounded::<Vec<u8>>();
    let notes_in = client
        .input_port("notes-in", move |list: &PacketList| {
            for p in list.iter() {
                let _ = note_tx.send(p.data().to_vec());
            }
        })
        .expect("notes input port");
    notes_in.connect_source(&notes_src).expect("connect notes source");

    // Forward Python SynthexisBridge replies -> CoreMIDI destination
    let (state_tx, state_rx) = unbounded::<serde_json::Value>();
    let forwarder = std::thread::spawn(move || {
        for line in py_out.lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            match v.get("ev").and_then(|x| x.as_str()) {
                Some("midi") => {
                    if let Some(arr) = v.get("bytes").and_then(|x| x.as_array()) {
                        let bytes: Vec<u8> = arr.iter().filter_map(|b| b.as_u64().map(|x| x as u8)).collect();
                        let _ = out_port.send(&dst, &PacketBuffer::new(0, &bytes));
                    }
                }
                Some("state") => {
                    let _ = state_tx.send(v);
                }
                _ => {}
            }
        }
    });

    // 1. Wait for Link::Up, Ableton mode, inventory loaded, and initial focus on Serum 2
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let v = b.view();
        if v.link == Link::Up && v.host == Host::Ableton && v.loaded && v.focus.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let (serum_key, af_key) = {
        let v = b.view();
        assert_eq!(v.link, Link::Up, "bridge link must come up over CoreMIDI");
        assert_eq!(v.host, Host::Ableton);
        assert!(v.loaded, "inventory must load");
        assert!(!v.targets.iter().any(|t| t.key.plugin.to_lowercase().contains("synthexis")), "self must be excluded");
        let af = v.targets.iter().find(|t| t.key.plugin == "Auto Filter").expect("Auto Filter").key.clone();
        let serum = v.targets.iter().find(|t| t.key.plugin == "Serum 2").expect("Serum 2").key.clone();
        assert!(v.targets.iter().any(|t| t.key.at == At::Fx { track: 1000, slot: 0 }), "return track missing");
        assert_eq!(v.lookup.get(&af).map(String::as_str), Some("ableton:AutoFilter2"));
        assert_eq!(v.focus.as_ref().map(|k| k.plugin.as_str()), Some("Serum 2"), "Boost.Python == focus failed");
        (serum, af)
    };

    // 2. Request plist for Auto Filter -> must return original_name ("Frequency", "Filter Type")
    b.want(&af_key);
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if b.view().params.as_ref().is_some_and(|(k, _)| *k == af_key) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let params = b.view().params.as_ref().and_then(|(k, r)| (k == &af_key).then(|| r.clone())).expect("plist").expect("plist ok");
    assert_eq!(params, vec![(0, "Frequency".into()), (1, "Filter Type".into())]);

    // 3. Move focus to Master Auto Filter, then write cross-channel to Track 1 Serum 2
    let _ = py_in.lock().write_all(b"{\"op\":\"focus_master\"}\n");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if b.view().focus.as_ref() == Some(&af_key) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(b.view().focus.as_ref(), Some(&af_key));

    b.write(&serum_key, 0, 0.75);
    std::thread::sleep(Duration::from_millis(200));
    let _ = py_in.lock().write_all(b"{\"op\":\"expire\"}\n");
    let st = state_rx.recv_timeout(Duration::from_secs(3)).expect("state reply");
    assert!((st["serum_val"].as_f64().unwrap() - 0.75).abs() < 1e-4, "cross-channel write failed: {st}");
    assert_eq!(st["begins"].as_u64(), Some(1), "begin_gesture missing: {st}");
    assert_eq!(st["ends"].as_u64(), Some(1), "end_gesture missing: {st}");

    // 4. Send MIDI notes -> verify both CoreMIDI "synthexis notes" AND native host queue
    b.notes(&[(0, 60, 100), (0, 60, 0)]);
    let mut got_midi = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while (!got_midi.contains(&[0x90, 60, 100]) || !got_midi.contains(&[0x80, 60, 0])) && Instant::now() < deadline {
        if let Ok(bytes) = note_rx.recv_timeout(Duration::from_millis(100)) {
            for msg in bytes.chunks_exact(3) {
                got_midi.push([msg[0], msg[1], msg[2]]);
            }
        }
    }
    assert!(got_midi.contains(&[0x90, 60, 100]), "note on missing: {got_midi:?}");
    assert!(got_midi.contains(&[0x80, 60, 0]), "note off missing: {got_midi:?}");

    let mut host_notes = Vec::new();
    midi::drain_host_notes(|ch, note, vel| host_notes.push((ch, note, vel)));
    assert_eq!(host_notes, vec![(0, 60, 100), (0, 60, 0)]);

    let _ = py_in.lock().write_all(b"{\"op\":\"quit\"}\n");
    let _ = child.wait();
    drop(py_in);
    let _ = forwarder.join();
}
