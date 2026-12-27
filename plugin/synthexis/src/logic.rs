//! Logic Pro bridge and shared CoreMIDI note port (also used by Ableton Live).
//!
//! Logic Pro has no public scripting API to list plugins or write arbitrary
//! plugin parameters. Instead this bridge:
//! - loads Logic's 87 stock plug-ins from `logic_stock.tsv` (fallback: `#logic:`
//!   blocks in `known.tsv`) plus third-party Audio Units / plugins from
//!   `known.tsv`,
//! - opens two CoreMIDI virtual sources:
//!   - `"synthexis control"` (CCs mapped via Logic's Controller Assignments Learn),
//!   - `"synthexis notes"` (plain Note On/Off, shared with Ableton Live mode),
//! - assigns each `(plugin, param_index)` a persistent safe CC slot in
//!   `~/Library/Application Support/synthexis/logic_cc.json`,
//! - provides a 3.5 s Learn/wiggle sweep so `Cmd+L` binds only the intended CC.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coremidi::{Client, PacketBuffer, VirtualSource};
use crossbeam_channel::{select, Receiver};
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::fl::{At, Bridge, ChannelRow, Key, Link, Target};
use crate::log::log;

const CONTROL_PORT: &str = "synthexis control";
const CONTROL_UID: i32 = 0x5359_4E03;
const NOTES_PORT: &str = "synthexis notes";
const NOTES_UID: i32 = 0x5359_4E04;

const LEARN_DURATION: Duration = Duration::from_millis(3500);
const LEARN_TICK: Duration = Duration::from_millis(50);

/// 76 safe CCs per MIDI channel (skips Bank Select 0/32, Mod 1, Breath 2,
/// Foot 4, Vol 7, Pan 10, Expr 11, Sustain 64, Portamento 65, Sostenuto 66,
/// Soft 67, Legato 68, Hold 69, All Sound Off 120..127).
const SAFE_CCS: &[u8] = &[
    16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
    48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
    70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85,
    86, 87, 88, 89, 90, 91, 92, 93, 94, 95,
    102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119,
];

/// CoreMIDI virtual source for MIDI notes ("synthexis notes"), shared by
/// Logic Pro and Ableton Live modes. Only `VirtualSource` is stored here
/// (`Send + Sync`); the owning `Client` stays alive on the bridge worker thread.
pub struct MidiNotePort {
    source: VirtualSource,
}

impl MidiNotePort {
    pub fn open() -> Result<(Client, Self), String> {
        let client = Client::new("synthexis-notes").map_err(|e| format!("MIDI client: {e}"))?;
        let source = client.virtual_source(NOTES_PORT).map_err(|e| format!("MIDI source: {e}"))?;
        if let Err(e) = source.set_property_integer("uniqueID", NOTES_UID) {
            log(&format!("midi-notes: unique id not set: {e}"));
        }
        log("midi-notes: \"synthexis notes\" port open");
        Ok((client, Self { source }))
    }

    pub fn send_notes(&self, ev: &[(u32, u8, u8)]) {
        for &(ch, pitch, vel) in ev {
            let c = (ch & 0x0F) as u8;
            let p = pitch & 0x7F;
            let v = vel.min(127);
            let msg = if v > 0 { [0x90 | c, p, v] } else { [0x80 | c, p, 0] };
            let _ = self.source.received(&PacketBuffer::new(0, &msg));
        }
    }

    pub fn all_notes_off(&self) {
        for c in 0u8..16 {
            let _ = self.source.received(&PacketBuffer::new(0, &[0xB0 | c, 123, 0]));
        }
    }
}

struct ControlPort {
    _client: Client,
    source: VirtualSource,
}

impl ControlPort {
    fn open() -> Result<Self, String> {
        let client = Client::new("synthexis-control").map_err(|e| format!("MIDI client: {e}"))?;
        let source = client.virtual_source(CONTROL_PORT).map_err(|e| format!("MIDI source: {e}"))?;
        if let Err(e) = source.set_property_integer("uniqueID", CONTROL_UID) {
            log(&format!("logic: unique id not set: {e}"));
        }
        log("logic: \"synthexis control\" port open");
        Ok(Self { _client: client, source })
    }

    fn send_cc(&self, ch: u8, cc: u8, v: u8) {
        let msg = [0xB0 | (ch & 0x0F), cc & 0x7F, v.min(127)];
        let _ = self.source.received(&PacketBuffer::new(0, &msg));
    }
}

/// Persistent mapping from `"{key.id()}#{index}"` to `(midi_ch_0based, cc)`.
#[derive(Clone, Debug)]
pub struct CcMap {
    path: PathBuf,
    slots: BTreeMap<String, (u8, u8)>,
    used: HashSet<(u8, u8)>,
}

impl CcMap {
    pub fn open(path: PathBuf) -> Self {
        let mut slots = BTreeMap::new();
        let mut used = HashSet::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) {
                for (k, v) in map {
                    if let (Some(ch), Some(cc)) = (
                        v.get(0).and_then(Value::as_u64).map(|x| x as u8),
                        v.get(1).and_then(Value::as_u64).map(|x| x as u8),
                    ) {
                        if ch < 16 && cc < 128 && used.insert((ch, cc)) {
                            slots.insert(k, (ch, cc));
                        }
                    }
                }
            }
        }
        Self { path, slots, used }
    }

    pub fn get(&self, key: &Key, index: u32) -> Option<(u8, u8)> {
        self.slots.get(&slot_id(key, index)).copied()
    }

    pub fn get_or_alloc(&mut self, key: &Key, index: u32) -> (u8, u8) {
        let id = slot_id(key, index);
        if let Some(&pair) = self.slots.get(&id) {
            return pair;
        }
        let pair = self.next_free().unwrap_or((15, 119));
        self.slots.insert(id, pair);
        self.used.insert(pair);
        if let Err(e) = self.save() {
            log(&format!("logic: logic_cc.json not saved: {e}"));
        }
        pair
    }

    fn next_free(&self) -> Option<(u8, u8)> {
        for ch in 0u8..16 {
            for &cc in SAFE_CCS {
                if !self.used.contains(&(ch, cc)) {
                    return Some((ch, cc));
                }
            }
        }
        None
    }

    fn save(&self) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut obj = serde_json::Map::with_capacity(self.slots.len());
        for (k, (ch, cc)) in &self.slots {
            obj.insert(k.clone(), json!([*ch, *cc]));
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text + "\n").map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

fn slot_id(key: &Key, index: u32) -> String {
    format!("{}#{index}", key.id())
}

fn cc_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SYNTHEXIS_LOGIC_CC") {
        return p.into();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/synthexis/logic_cc.json")
}

fn completion_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SYNTHEXIS_COMPLETION_DIR") {
        return d.into();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/synthexis/completion")
}

#[derive(Clone, Debug)]
struct Learning {
    key: Key,
    index: u32,
    ch: u8,
    cc: u8,
    started: Instant,
    until: Instant,
}

/// Shared Logic Pro bridge state held by `fl::Bridge` while in Logic mode.
pub struct LogicState {
    cc_map: Mutex<CcMap>,
    learning: Mutex<Option<Learning>>,
}

impl LogicState {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self { cc_map: Mutex::new(CcMap::open(path)), learning: Mutex::new(None) })
    }

    pub fn start_learn(&self, key: &Key, index: u32) {
        let (ch, cc) = self.cc_map.lock().get_or_alloc(key, index);
        let now = Instant::now();
        *self.learning.lock() = Some(Learning {
            key: key.clone(),
            index,
            ch,
            cc,
            started: now,
            until: now + LEARN_DURATION,
        });
        log(&format!("logic: learn started for {} #{index} on Ch {} CC {cc}", key.plugin, ch + 1));
    }

    pub fn stop_learn(&self) {
        *self.learning.lock() = None;
    }

    /// Returns `(midi_ch_1based, cc, is_learning_now)` for `(key, index)`.
    pub fn cc_info(&self, key: &Key, index: u32) -> (u8, u8, bool) {
        let learning_now = self
            .learning
            .lock()
            .as_ref()
            .filter(|l| l.until > Instant::now() && l.key == *key && l.index == index)
            .map(|l| (l.ch + 1, l.cc, true));
        if let Some(info) = learning_now {
            return info;
        }
        let (ch, cc) = self.cc_map.lock().get(key, index).unwrap_or((0, SAFE_CCS[0]));
        (ch + 1, cc, false)
    }

    fn alloc(&self, key: &Key, index: u32) -> (u8, u8) {
        self.cc_map.lock().get_or_alloc(key, index)
    }

    fn active_learn(&self) -> Option<Learning> {
        let mut g = self.learning.lock();
        if g.as_ref().is_some_and(|l| l.until <= Instant::now()) {
            *g = None;
        }
        g.clone()
    }
}

/// Loaded lightweight catalog for Logic Pro mode (headers only; parameter
/// lists are loaded lazily on demand in `load_params`).
pub struct Catalog {
    pub targets: Vec<Target>,
    pub lookup: HashMap<Key, String>,
}

/// Parses plugin headers from `logic_stock.tsv` (preferred) + third-party
/// plugins from `known.tsv` without keeping all 112k parameter strings in RAM.
pub fn load_catalog(dir: &Path) -> Catalog {
    let mut stock_inst: BTreeMap<String, String> = BTreeMap::new();
    let mut stock_fx: BTreeMap<String, String> = BTreeMap::new();

    if let Ok(tsv) = std::fs::read_to_string(dir.join("logic_stock.tsv")) {
        for line in tsv.lines().skip(1) {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 5 {
                continue;
            }
            let (lookup, display, kind) = (cols[0].trim(), cols[1].trim(), cols[2].trim());
            if lookup.is_empty() || display.is_empty() {
                continue;
            }
            let map = if kind.eq_ignore_ascii_case("Instruments") { &mut stock_inst } else { &mut stock_fx };
            map.entry(display.to_string()).or_insert_with(|| lookup.to_string());
        }
    }

    // Exported JSON plugins carry proper display names (e.g. "Xfer Records/Serum 2").
    let mut exported_names: HashMap<String, String> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(val) = serde_json::from_str::<Value>(&text) {
                    if let Some(pid) = val.get("plugin_id").and_then(Value::as_str) {
                        let name = pid.rsplit('/').next().unwrap_or(pid).trim();
                        if !name.is_empty() {
                            exported_names.insert(name.to_lowercase(), name.to_string());
                        }
                    }
                }
            }
        }
    }

    let mut third_party: BTreeSet<String> = BTreeSet::new();
    let use_known_logic = stock_inst.is_empty() && stock_fx.is_empty();
    if let Ok(known) = std::fs::read_to_string(dir.join("known.tsv")) {
        for line in known.lines() {
            if line.contains('\t') {
                continue;
            }
            let Some(header) = line.strip_prefix('#') else { continue };
            let h = header.trim();
            let low = h.to_lowercase();
            if let Some(rest) = h.strip_prefix("logic:").or_else(|| h.strip_prefix("Logic:")) {
                if use_known_logic {
                    let display = title_case(rest.trim());
                    stock_fx.entry(display.clone()).or_insert_with(|| format!("logic:{display}"));
                }
            } else if !low.starts_with("ableton:")
                && !low.starts_with("fruity")
                && !low.starts_with("fl ")
                && low != "synthexis"
                && !low.is_empty()
            {
                let display = exported_names.get(&low).cloned().unwrap_or_else(|| title_case(h));
                third_party.insert(display);
            }
        }
    }

    let mut targets = Vec::with_capacity(stock_inst.len() + stock_fx.len() + third_party.len());
    let mut lookup = HashMap::with_capacity(stock_inst.len() + stock_fx.len());

    for (slot, (name, lk)) in stock_inst.into_iter().enumerate() {
        let key = Key { at: At::Logic { group: 0, slot: slot as u32 }, plugin: name };
        targets.push(Target { key: key.clone(), track: 0, track_name: "Logic Instruments".into() });
        lookup.insert(key, lk);
    }
    for (slot, (name, lk)) in stock_fx.into_iter().enumerate() {
        let key = Key { at: At::Logic { group: 1, slot: slot as u32 }, plugin: name };
        targets.push(Target { key: key.clone(), track: 1, track_name: "Logic Effects".into() });
        lookup.insert(key, lk);
    }
    for (slot, name) in third_party.into_iter().enumerate() {
        let key = Key { at: At::Logic { group: 2, slot: slot as u32 }, plugin: name };
        targets.push(Target { key, track: 2, track_name: "Audio Units".into() });
    }

    Catalog { targets, lookup }
}

/// Loads one plugin's ordered, deduplicated parameter names lazily from
/// `logic_stock.tsv` (for Logic stock plugins) or `known.tsv`.
pub fn load_params(dir: &Path, key: &Key, lookup: Option<&str>) -> Result<Vec<(u32, String)>, String> {
    let mut params: Vec<String> = Vec::new();
    let is_stock = matches!(key.at, At::Logic { group: 0 | 1, .. });
    if is_stock {
        if let Ok(tsv) = std::fs::read_to_string(dir.join("logic_stock.tsv")) {
            let want_lk = lookup.unwrap_or("");
            for line in tsv.lines().skip(1) {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 5 {
                    continue;
                }
                let (lk, display, param) = (cols[0].trim(), cols[1].trim(), cols[4].trim());
                if !param.is_empty()
                    && (display.eq_ignore_ascii_case(&key.plugin) || (!want_lk.is_empty() && lk.eq_ignore_ascii_case(want_lk)))
                    && !params.iter().any(|p| p.eq_ignore_ascii_case(param))
                {
                    params.push(param.to_string());
                }
            }
        }
    }
    if params.is_empty() {
        if let Ok(known) = std::fs::read_to_string(dir.join("known.tsv")) {
            let want_low = key.plugin.to_lowercase();
            let want_logic = format!("logic:{want_low}");
            let mut active = false;
            for line in known.lines() {
                if let Some((param, _)) = line.split_once('\t') {
                    if active {
                        let p = param.trim();
                        if !p.is_empty() && !params.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                            params.push(p.to_string());
                        }
                    }
                } else if let Some(header) = line.strip_prefix('#') {
                    let h = header.trim().to_lowercase();
                    active = if is_stock { h == want_logic } else { h == want_low };
                }
            }
        }
    }
    if params.is_empty() {
        Err(format!("no parameter list for {}", key.plugin))
    } else {
        Ok(params.into_iter().enumerate().map(|(i, p)| (i as u32, p)).collect())
    }
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(first) => first.to_uppercase().collect::<String>() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn midi_channels() -> Vec<ChannelRow> {
    (0..16u32)
        .map(|i| ChannelRow { index: i, name: format!("MIDI Ch {}", i + 1), plugin: String::new() })
        .collect()
}

/// Runs the Logic Pro bridge loop until `reconfigure` fires (returns `true`)
/// or channels close (returns `false`).
pub fn run(
    b: &'static Bridge,
    want: &Receiver<Key>,
    writes: &Receiver<(Key, u32, f32)>,
    reconfigure: &Receiver<()>,
) -> bool {
    let state = LogicState::new(cc_path());
    b.set_logic_state(Some(Arc::clone(&state)));

    let ctrl = match ControlPort::open() {
        Ok(p) => Some(p),
        Err(e) => {
            log(&format!("logic: control port not opened: {e}"));
            None
        }
    };
    let (_notes_client, notes) = match MidiNotePort::open() {
        Ok((c, p)) => {
            let p = Arc::new(p);
            b.set_note_port(Some(Arc::clone(&p)));
            (Some(c), Some(p))
        }
        Err(e) => {
            log(&format!("logic: note port not opened: {e}"));
            (None, None)
        }
    };

    let dir = completion_dir();
    let cat = load_catalog(&dir);
    let n_targets = cat.targets.len();
    let n_stock = cat.lookup.len();
    let lookup_ref = cat.lookup.clone();
    let mut param_cache: HashMap<Key, Vec<(u32, String)>> = HashMap::new();
    log(&format!("logic: catalog ready ({n_targets} plugins, {n_stock} Logic stock, lazy params)"));

    b.update(|v| {
        v.host = crate::host::Host::Logic;
        v.link = Link::Up;
        v.targets = cat.targets;
        v.lookup = cat.lookup;
        v.channels = midi_channels();
        v.loaded = true;
    });
    if let Some(n) = &notes {
        n.all_notes_off();
    }

    loop {
        let learn = state.active_learn();
        if let (Some(l), Some(c)) = (&learn, &ctrl) {
            let phase = (l.started.elapsed().as_secs_f32() * 1.4) % 2.0;
            let tri = if phase < 1.0 { phase } else { 2.0 - phase };
            c.send_cc(l.ch, l.cc, (tri * 127.0).round().clamp(0.0, 127.0) as u8);
        }
        let wait = if learn.is_some() { LEARN_TICK } else { Duration::from_millis(250) };
        select! {
            recv(reconfigure) -> r => {
                state.stop_learn();
                return r.is_ok();
            }
            recv(want) -> k => match k {
                Ok(key) => {
                    let res = match param_cache.get(&key) {
                        Some(p) => Ok(p.clone()),
                        None => {
                            let loaded = load_params(&dir, &key, lookup_ref.get(&key).map(String::as_str));
                            if let Ok(p) = &loaded {
                                param_cache.insert(key.clone(), p.clone());
                            }
                            loaded
                        }
                    };
                    b.set_params(key, res);
                }
                Err(_) => return false,
            },
            recv(writes) -> w => match w {
                Ok(first) => {
                    let active = state.active_learn();
                    for (key, index, val) in std::iter::once(first).chain(writes.try_iter()) {
                        if let Some(l) = &active {
                            if l.key != key || l.index != index {
                                continue;
                            }
                        }
                        let (ch, cc) = state.alloc(&key, index);
                        let byte = (val.clamp(0.0, 1.0) * 127.0).round() as u8;
                        if let Some(c) = &ctrl {
                            c.send_cc(ch, cc, byte);
                        }
                    }
                }
                Err(_) => return false,
            },
            default(wait) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_cc_pool_skips_reserved_controllers() {
        assert_eq!(SAFE_CCS.len(), 76);
        for banned in [0u8, 1, 2, 4, 7, 10, 11, 32, 64, 65, 66, 67, 68, 69, 120, 121, 122, 123, 124, 125, 126, 127] {
            assert!(!SAFE_CCS.contains(&banned), "CC {banned} must not be in SAFE_CCS");
        }
    }

    #[test]
    fn cc_map_allocates_persists_and_reuses() {
        let dir = std::env::temp_dir().join(format!("synthexis-logic-cc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("logic_cc.json");
        let k1 = Key { at: At::Logic { group: 0, slot: 0 }, plugin: "Alchemy".into() };
        let k2 = Key { at: At::Logic { group: 1, slot: 0 }, plugin: "Channel EQ".into() };
        {
            let mut m = CcMap::open(path.clone());
            let a = m.get_or_alloc(&k1, 0);
            let b = m.get_or_alloc(&k1, 1);
            let c = m.get_or_alloc(&k2, 0);
            assert_eq!(a, (0, 16));
            assert_eq!(b, (0, 17));
            assert_eq!(c, (0, 18));
            assert_eq!(m.get_or_alloc(&k1, 0), a);
        }
        let reloaded = CcMap::open(path);
        assert_eq!(reloaded.get(&k1, 0), Some((0, 16)));
        assert_eq!(reloaded.get(&k2, 0), Some((0, 18)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_loads_shipped_logic_stock_and_third_party() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assistant/completion");
        let cat = load_catalog(&dir);
        assert!(cat.targets.len() > 87, "got {}", cat.targets.len());
        let alchemy = cat.targets.iter().find(|t| t.key.plugin == "Alchemy");
        assert!(alchemy.is_some(), "Alchemy missing");
        let ak = alchemy.map(|t| t.key.clone()).unwrap_or(Key { at: At::Logic { group: 0, slot: 0 }, plugin: String::new() });
        assert_eq!(cat.lookup.get(&ak).map(String::as_str), Some("logic:Alchemy"));
        assert!(load_params(&dir, &ak, Some("logic:Alchemy")).is_ok_and(|p| !p.is_empty()));
        let eq = cat.targets.iter().find(|t| t.key.plugin == "Channel EQ");
        assert!(eq.is_some_and(|t| matches!(t.key.at, At::Logic { group: 1, .. })));
    }
}
