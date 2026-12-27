//! Camera relay over a local Unix domain socket so the Logic Pro AU
//! (hosted inside `AUHostingServiceXPC`, which lacks
//! `NSCameraUsageDescription`) receives live signals, overlays and
//! downscaled previews from `synthexis.app --camera-relay`.
//!
//! Wire format: `[u32 len_le][u8 kind][payload]`.
//! - Client -> Server: `KIND_DEMAND` (1): `[camera: u8, perception: u8, preview: u8]`
//! - Server -> Client:
//!   - `KIND_AUTH` (10): UTF-8 authorization status string
//!   - `KIND_SAMPLE` (11): `u16 sig_len, sig_utf8, f32 val, f32 conf, u64 ts_ns, u8 present`
//!   - `KIND_OVERLAY` (12): JSON payload holding hand skeletons + face state/boxes
//!   - `KIND_PREVIEW` (13): `u16 w, u16 h, w*h*4 RGBA bytes` (full resolution)

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::engine::camera::{EngineShared, Preview, NO_HOST_ACCESS};
use crate::engine::geom::FaceGeom;
use crate::engine::{self, Demand, FaceSeen, SignalSubscriber};
use crate::log::log;
use crate::signal::Sample;

pub const KIND_DEMAND: u8 = 1;
pub const KIND_AUTH: u8 = 10;
pub const KIND_SAMPLE: u8 = 11;
pub const KIND_OVERLAY: u8 = 12;
pub const KIND_PREVIEW: u8 = 13;

const MAX_FRAME: usize = 8 * 1024 * 1024;
const IDLE_EXIT: Duration = Duration::from_secs(10);
const DEMAND_POLL: Duration = Duration::from_millis(120);
const OVERLAY_EVERY: Duration = Duration::from_millis(33);
const PREVIEW_EVERY: Duration = Duration::from_millis(33);

static RELAY_DEMAND: Mutex<Option<Demand>> = Mutex::new(None);
static RELAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static RELAY_PREVIEW: AtomicBool = AtomicBool::new(false);

/// If this process is the camera-relay server, returns the aggregated
/// demand of all connected clients so `engine().demand()` drives capture.
pub fn server_demand() -> Option<Demand> {
    if RELAY_ACTIVE.load(Ordering::Acquire) {
        *RELAY_DEMAND.lock()
    } else {
        None
    }
}

/// True when this process runs the camera-relay server and at least one
/// connected client requested live preview frames.
pub fn wants_preview() -> bool {
    RELAY_PREVIEW.load(Ordering::Acquire)
}

pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SYNTHEXIS_CAM_SOCK") {
        return p.into();
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/synthexis/cam-relay.sock")
}

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let len = (payload.len() as u32).to_le_bytes();
    w.write_all(&len)?;
    w.write_all(&[kind])?;
    w.write_all(payload)?;
    Ok(())
}

pub fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 5];
    r.read_exact(&mut hdr)?;
    let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "relay frame too large"));
    }
    let kind = hdr[4];
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((kind, payload))
}

pub fn encode_demand(d: Demand, preview: bool) -> [u8; 3] {
    [u8::from(d.camera), u8::from(d.perception), u8::from(preview)]
}

pub fn decode_demand(p: &[u8]) -> Option<(Demand, bool)> {
    if p.len() < 3 {
        return None;
    }
    Some((Demand { camera: p[0] != 0, perception: p[1] != 0 }, p[2] != 0))
}

pub fn encode_sample(signal_id: &str, s: &Sample) -> Vec<u8> {
    let sig = signal_id.as_bytes();
    let mut out = Vec::with_capacity(2 + sig.len() + 17);
    out.extend_from_slice(&(sig.len() as u16).to_le_bytes());
    out.extend_from_slice(sig);
    out.extend_from_slice(&s.value.to_le_bytes());
    out.extend_from_slice(&s.confidence.to_le_bytes());
    out.extend_from_slice(&s.t_capture_ns.to_le_bytes());
    out.push(u8::from(s.present));
    out
}

pub fn decode_sample(p: &[u8]) -> Option<(String, Sample)> {
    if p.len() < 2 {
        return None;
    }
    let n = u16::from_le_bytes([p[0], p[1]]) as usize;
    let rest = p.get(2..)?;
    if rest.len() < n + 17 {
        return None;
    }
    let sig = std::str::from_utf8(&rest[..n]).ok()?.to_string();
    let b = &rest[n..];
    let value = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let confidence = f32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let t_capture_ns = u64::from_le_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]);
    let present = b[16] != 0;
    Some((sig, Sample { value, confidence, t_capture_ns, present }))
}

#[derive(Serialize, Deserialize)]
struct FaceGeomWire {
    face: Option<[f32; 4]>,
    eyes: [Option<[f32; 4]>; 2],
    mouth: Option<[f32; 4]>,
}

#[derive(Serialize, Deserialize)]
struct OverlayWire {
    skeleton: [Option<(Vec<[f32; 2]>, u64)>; 2],
    face: Option<(FaceSeen, u64)>,
    face_geom: Option<(FaceGeomWire, u64)>,
    masks: [Option<(u8, u64)>; 2],
    hand_speed: [Option<(f32, u64)>; 2],
    finger_values: [Option<([f32; 5], u64)>; 2],
}

fn capture_overlay() -> Vec<u8> {
    let sk = engine::SKELETON.lock().clone();
    let skeleton = [
        sk[0].map(|(j, t)| (j.to_vec(), t)),
        sk[1].map(|(j, t)| (j.to_vec(), t)),
    ];
    let face = *engine::FACE.lock();
    let face_geom = engine::FACE_GEOM.lock().map(|(g, t)| {
        (FaceGeomWire { face: g.face, eyes: g.eyes, mouth: g.mouth }, t)
    });
    let masks = *engine::MASKS.lock();
    let hand_speed = *engine::HAND_SPEED.lock();
    let finger_values = *engine::FINGER_VALUES.lock();
    serde_json::to_vec(&OverlayWire { skeleton, face, face_geom, masks, hand_speed, finger_values }).unwrap_or_default()
}

fn apply_overlay(bytes: &[u8]) {
    let Ok(w) = serde_json::from_slice::<OverlayWire>(bytes) else { return };
    {
        let mut sk = engine::SKELETON.lock();
        for i in 0..2 {
            if let Some((pts, t)) = &w.skeleton[i] {
                if let Ok(arr) = pts.clone().try_into() {
                    sk[i] = Some((arr, *t));
                }
            } else {
                sk[i] = None;
            }
        }
    }
    *engine::FACE.lock() = w.face;
    *engine::FACE_GEOM.lock() = w.face_geom.map(|(g, t)| {
        (FaceGeom { face: g.face, eyes: g.eyes, mouth: g.mouth }, t)
    });
    *engine::MASKS.lock() = w.masks;
    *engine::HAND_SPEED.lock() = w.hand_speed;
    *engine::FINGER_VALUES.lock() = w.finger_values;
}

/// Encodes preview for the socket at full resolution (1280x720 RGBA is 3.69 MB,
/// well under `MAX_FRAME` 8 MB, with zero downscale cost).
fn encode_preview(p: &Preview) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + p.rgba.len());
    out.extend_from_slice(&(p.w as u16).to_le_bytes());
    out.extend_from_slice(&(p.h as u16).to_le_bytes());
    out.extend_from_slice(&p.rgba);
    out
}

fn decode_preview(p: &[u8]) -> Option<Preview> {
    if p.len() < 4 {
        return None;
    }
    let w = u16::from_le_bytes([p[0], p[1]]) as usize;
    let h = u16::from_le_bytes([p[2], p[3]]) as usize;
    let need = w.checked_mul(h)?.checked_mul(4)?;
    let rgba = p.get(4..4 + need)?.to_vec();
    Some(Preview { w, h, rgba })
}

// --- Server -----------------------------------------------------------------

struct ClientSlot {
    stream: Mutex<UnixStream>,
    demand: Mutex<Demand>,
    preview: AtomicBool,
    alive: AtomicBool,
}

static CLIENTS: OnceLock<Mutex<Vec<Arc<ClientSlot>>>> = OnceLock::new();
static CLIENT_COUNT: AtomicUsize = AtomicUsize::new(0);

fn clients() -> &'static Mutex<Vec<Arc<ClientSlot>>> {
    CLIENTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn refresh_server_demand() {
    let list = clients().lock();
    let agg = list
        .iter()
        .filter(|c| c.alive.load(Ordering::Relaxed))
        .fold(Demand::default(), |acc, c| acc.or(*c.demand.lock()));
    let want_preview = list
        .iter()
        .any(|c| c.alive.load(Ordering::Relaxed) && c.preview.load(Ordering::Relaxed));
    *RELAY_DEMAND.lock() = Some(agg);
    RELAY_PREVIEW.store(want_preview, Ordering::Release);
    CLIENT_COUNT.store(list.iter().filter(|c| c.alive.load(Ordering::Relaxed)).count(), Ordering::Relaxed);
}

fn broadcast(kind: u8, payload: &[u8], only_preview: bool) {
    let list: Vec<Arc<ClientSlot>> = clients().lock().clone();
    let mut dropped = false;
    for c in list {
        if !c.alive.load(Ordering::Relaxed) {
            continue;
        }
        if only_preview && !c.preview.load(Ordering::Relaxed) {
            continue;
        }
        if write_frame(&mut *c.stream.lock(), kind, payload).is_err() {
            c.alive.store(false, Ordering::Relaxed);
            dropped = true;
        }
    }
    if dropped {
        clients().lock().retain(|c| c.alive.load(Ordering::Relaxed));
        refresh_server_demand();
    }
}

struct RelaySubscriber;

impl SignalSubscriber for RelaySubscriber {
    fn needs(&self) -> Demand {
        server_demand().unwrap_or_default()
    }

    fn on_sample(&self, signal_id: &str, sample: &Sample) {
        if !signal_id.starts_with("cam0.") || CLIENT_COUNT.load(Ordering::Acquire) == 0 {
            return;
        }
        let payload = encode_sample(signal_id, sample);
        broadcast(KIND_SAMPLE, &payload, false);
    }
}

/// Starts the headless camera relay daemon (`synthexis.app --camera-relay`).
pub fn run_relay_server() -> i32 {
    let sock = socket_path();
    run_relay_server_at(&sock)
}

pub fn run_relay_server_at(sock: &Path) -> i32 {
    // Set Accessory activation policy so macOS shows no Dock icon.
    set_accessory_policy();
    if let Some(dir) = sock.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(sock);
    let listener = match UnixListener::bind(sock) {
        Ok(l) => l,
        Err(e) => {
            log(&format!("cam-relay: bind {} failed: {e}", sock.display()));
            return 1;
        }
    };
    let _ = listener.set_nonblocking(true);
    RELAY_ACTIVE.store(true, Ordering::Release);
    *RELAY_DEMAND.lock() = Some(Demand::default());

    let sub: Arc<dyn SignalSubscriber> = Arc::new(RelaySubscriber);
    let eng = engine::engine();
    engine::Engine::subscribe(&sub);
    engine::perception::start();
    log(&format!("cam-relay: listening on {}", sock.display()));

    let mut idle_since: Option<Instant> = None;
    let mut last_auth = String::new();
    let mut last_overlay = Instant::now();
    let mut last_preview = Instant::now();
    let mut last_preview_ptr: Option<Arc<Preview>> = None;

    loop {
        while let Ok((stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            let reader_stream = match stream.try_clone() {
                Ok(s) => s,
                Err(_) => continue,
            };
            let slot = Arc::new(ClientSlot {
                stream: Mutex::new(stream),
                demand: Mutex::new(Demand { camera: true, perception: true }),
                preview: AtomicBool::new(false),
                alive: AtomicBool::new(true),
            });
            clients().lock().push(Arc::clone(&slot));
            refresh_server_demand();
            idle_since = None;
            let auth_now = eng.camera.auth_status.lock().clone();
            let _ = write_frame(&mut *slot.stream.lock(), KIND_AUTH, auth_now.as_bytes());
            spawn_client_reader(slot, reader_stream);
        }

        let auth = eng.camera.auth_status.lock().clone();
        if auth != last_auth {
            last_auth.clone_from(&auth);
            broadcast(KIND_AUTH, auth.as_bytes(), false);
        }

        if CLIENT_COUNT.load(Ordering::Acquire) > 0 {
            idle_since = None;
            if last_overlay.elapsed() >= OVERLAY_EVERY {
                last_overlay = Instant::now();
                let ov = capture_overlay();
                broadcast(KIND_OVERLAY, &ov, false);
            }
            if last_preview.elapsed() >= PREVIEW_EVERY {
                last_preview = Instant::now();
                let want_prev = clients().lock().iter().any(|c| c.preview.load(Ordering::Relaxed));
                if want_prev {
                    let prev = eng.camera.preview.lock().clone();
                    if let Some(p) = prev {
                        let is_new = last_preview_ptr.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &p));
                        if is_new {
                            let bytes = encode_preview(&p);
                            last_preview_ptr = Some(p);
                            broadcast(KIND_PREVIEW, &bytes, true);
                        }
                    }
                }
            }
        } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= IDLE_EXIT {
            log("cam-relay: no clients, exiting");
            break;
        }

        std::thread::sleep(Duration::from_millis(16));
    }

    let _ = std::fs::remove_file(sock);
    RELAY_PREVIEW.store(false, Ordering::Release);
    RELAY_ACTIVE.store(false, Ordering::Release);
    0
}

fn spawn_client_reader(slot: Arc<ClientSlot>, mut stream: UnixStream) {
    let _ = std::thread::Builder::new().name("cam-relay-client".into()).spawn(move || loop {
        match read_frame(&mut stream) {
            Ok((KIND_DEMAND, payload)) => {
                if let Some((d, prev)) = decode_demand(&payload) {
                    *slot.demand.lock() = d;
                    slot.preview.store(prev, Ordering::Release);
                    refresh_server_demand();
                }
            }
            Ok(_) => {}
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
                if !slot.alive.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(_) => {
                slot.alive.store(false, Ordering::Relaxed);
                clients().lock().retain(|c| c.alive.load(Ordering::Relaxed));
                refresh_server_demand();
                break;
            }
        }
    });
}

#[allow(unsafe_code)]
fn set_accessory_policy() {
    // Call [NSApplication sharedApplication] + setActivationPolicy:1 (Accessory)
    // dynamically via objc2 so we avoid linking objc2-app-kit directly.
    use objc2::runtime::AnyClass;
    if let Some(cls) = AnyClass::get(c"NSApplication") {
        // SAFETY: standard AppKit singleton and NSApplicationActivationPolicyAccessory = 1.
        unsafe {
            let app: *mut objc2::runtime::AnyObject = objc2::msg_send![cls, sharedApplication];
            if !app.is_null() {
                let _: bool = objc2::msg_send![app, setActivationPolicy: 1isize];
            }
        }
    }
}

// --- Client -----------------------------------------------------------------

fn find_helper_app() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SYNTHEXIS_APP_PATH") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let candidates = [
        PathBuf::from(&home).join("Library/Application Support/synthexis/synthexis.app"),
        PathBuf::from("/Applications/synthexis.app"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

fn launch_helper(app: &Path) -> bool {
    log(&format!("cam-relay: launching helper {}", app.display()));
    std::process::Command::new("/usr/bin/open")
        .args(["-g", "-a"])
        .arg(app)
        .args(["--args", "--camera-relay"])
        .status()
        .is_ok_and(|s| s.success())
}

fn connect_or_launch(sock: &Path) -> Option<UnixStream> {
    if let Ok(s) = UnixStream::connect(sock) {
        return Some(s);
    }
    let app = find_helper_app()?;
    if !launch_helper(&app) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(s) = UnixStream::connect(sock) {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// Runs in the Logic Pro AU when the host declares no camera permission.
/// Connects to `synthexis.app --camera-relay` (launching it if needed) and
/// feeds live signals, overlays and previews into the local engine.
pub fn run_client(shared: Arc<EngineShared>) {
    let sock = socket_path();
    let mut attempts = 0u32;
    loop {
        let Some(mut stream) = connect_or_launch(&sock) else {
            attempts += 1;
            log(&format!("cam-relay: helper unreachable (attempt {attempts})"));
            if attempts >= 2 {
                *shared.auth_status.lock() = NO_HOST_ACCESS.into();
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        attempts = 0;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
        log("cam-relay: connected to helper");

        let mut writer = match stream.try_clone() {
            Ok(w) => w,
            Err(_) => continue,
        };
        let mut last_demand = Instant::now() - DEMAND_POLL;
        let mut last_iv: Option<Instant> = None;

        loop {
            if last_demand.elapsed() >= DEMAND_POLL {
                last_demand = Instant::now();
                let d = engine::engine().demand();
                let prev = crate::editor::OPEN_EDITORS.load(Ordering::Acquire) > 0;
                if write_frame(&mut writer, KIND_DEMAND, &encode_demand(d, prev)).is_err() {
                    break;
                }
            }
            match read_frame(&mut stream) {
                Ok((KIND_AUTH, payload)) => {
                    if let Ok(s) = String::from_utf8(payload) {
                        *shared.auth_status.lock() = s;
                    }
                }
                Ok((KIND_SAMPLE, payload)) => {
                    if let Some((sig, sample)) = decode_sample(&payload) {
                        if sig == crate::signal::SIG_BRIGHTNESS {
                            let now = Instant::now();
                            shared.frame_count.fetch_add(1, Ordering::Relaxed);
                            shared.running.store(true, Ordering::Relaxed);
                            *shared.last_cb.lock() = Some(now);
                            if let Some(prev) = last_iv {
                                let mut iv = shared.intervals_ms.lock();
                                iv.push_back(now.duration_since(prev).as_secs_f64() * 1000.0);
                                while iv.len() > 300 {
                                    iv.pop_front();
                                }
                            }
                            last_iv = Some(now);
                        }
                        engine::engine().emit(&sig, &sample);
                    }
                }
                Ok((KIND_OVERLAY, payload)) => {
                    apply_overlay(&payload);
                }
                Ok((KIND_PREVIEW, payload)) => {
                    if crate::editor::OPEN_EDITORS.load(Ordering::Acquire) > 0 {
                        if let Some(p) = decode_preview(&payload) {
                            *shared.preview.lock() = Some(Arc::new(p));
                        }
                    }
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => break,
            }
        }
        shared.running.store(false, Ordering::Relaxed);
        log("cam-relay: disconnected from helper, retrying");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_and_demand_round_trip() {
        let s = Sample { value: 0.42, confidence: 0.9, t_capture_ns: 123_456_789, present: true };
        let enc = encode_sample("cam0.hand.R.openness", &s);
        let (sig, dec) = decode_sample(&enc).unwrap_or_else(|| (String::new(), Sample { value: 0.0, confidence: 0.0, t_capture_ns: 0, present: false }));
        assert_eq!(sig, "cam0.hand.R.openness");
        assert!((dec.value - s.value).abs() < 1e-6);
        assert!((dec.confidence - s.confidence).abs() < 1e-6);
        assert_eq!(dec.t_capture_ns, s.t_capture_ns);
        assert!(dec.present);

        let d = Demand { camera: true, perception: false };
        let bytes = encode_demand(d, true);
        assert_eq!(decode_demand(&bytes), Some((d, true)));
    }

    #[test]
    fn socket_frame_round_trip() {
        let dir = std::env::temp_dir().join(format!("synthexis-relay-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("test.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock);
        assert!(listener.is_ok());
        let listener = match listener {
            Ok(l) => l,
            Err(_) => return,
        };
        let sock_c = sock.clone();
        let h = std::thread::spawn(move || {
            let Ok(mut c) = UnixStream::connect(&sock_c) else { return false };
            let _ = write_frame(&mut c, KIND_DEMAND, &encode_demand(Demand { camera: true, perception: true }, true));
            matches!(read_frame(&mut c), Ok((KIND_AUTH, p)) if p == b"authorized")
        });
        if let Ok((mut s, _)) = listener.accept() {
            if let Ok((kind, payload)) = read_frame(&mut s) {
                assert_eq!(kind, KIND_DEMAND);
                assert_eq!(decode_demand(&payload), Some((Demand { camera: true, perception: true }, true)));
                let _ = write_frame(&mut s, KIND_AUTH, b"authorized");
            }
        }
        assert!(h.join().unwrap_or(false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
