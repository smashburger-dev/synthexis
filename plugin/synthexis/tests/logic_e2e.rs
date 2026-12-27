//! Real macOS CoreMIDI end-to-end test for Logic Pro:
//! Verifies `"synthexis control"` and `"synthexis notes"` virtual sources,
//! catalog & lazy parameter loading, unique CC allocation, instant Learn wiggle,
//! learned persistence into `active_logic`, cross-channel CC writes, and notes.

#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use coremidi::{Client, PacketList, Sources};
use crossbeam_channel::unbounded;
use synthexis::fl::{self, Link};
use synthexis::host::Host;
use synthexis::midi;

fn find_source(name: &str) -> Option<coremidi::Source> {
    Sources.into_iter().find(|s| s.name().as_deref() == Some(name))
}

#[test]
fn logic_pro_full_coremidi_e2e() {
    let tmp = std::env::temp_dir().join(format!("synthexis-logic-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let cc_file = tmp.join("logic_cc.json");
    let comp_dir = format!("{}/../assistant/completion", env!("CARGO_MANIFEST_DIR"));

    std::env::set_var("SYNTHEXIS_HOST", "logic");
    std::env::set_var("SYNTHEXIS_LOGIC_CC", &cc_file);
    std::env::set_var("SYNTHEXIS_COMPLETION_DIR", &comp_dir);

    let b = fl::bridge();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let v = b.view();
        if v.link == Link::Up && v.host == Host::Logic && v.loaded && find_source("synthexis control").is_some() && find_source("synthexis notes").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let (alchemy, eq) = {
        let v = b.view();
        assert_eq!(v.link, Link::Up);
        assert_eq!(v.host, Host::Logic);
        assert!(v.loaded);
        let a = v.targets.iter().find(|t| t.key.plugin == "Alchemy").expect("Alchemy").key.clone();
        let e = v.targets.iter().find(|t| t.key.plugin == "Channel EQ").expect("Channel EQ").key.clone();
        (a, e)
    };

    let client = Client::new("logic-e2e-harness").expect("coremidi client");
    let (ctrl_tx, ctrl_rx) = unbounded::<Vec<u8>>();
    let ctrl_in = client
        .input_port("ctrl-in", move |list: &PacketList| {
            for p in list.iter() {
                let _ = ctrl_tx.send(p.data().to_vec());
            }
        })
        .expect("ctrl input port");
    ctrl_in.connect_source(&find_source("synthexis control").expect("control source")).expect("connect ctrl");

    let (notes_tx, notes_rx) = unbounded::<Vec<u8>>();
    let notes_in = client
        .input_port("notes-in", move |list: &PacketList| {
            for p in list.iter() {
                let _ = notes_tx.send(p.data().to_vec());
            }
        })
        .expect("notes input port");
    notes_in.connect_source(&find_source("synthexis notes").expect("notes source")).expect("connect notes");

    // 1. Lazy parameter list for Alchemy
    b.want(&alchemy);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if b.view().params.as_ref().is_some_and(|(k, _)| *k == alchemy) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let a_params = b.view().params.as_ref().and_then(|(k, r)| (k == &alchemy).then(|| r.clone())).expect("alchemy params").expect("ok");
    assert!(!a_params.is_empty());

    // 2. Distinct CC slots, initially not learned
    let (ch1, cc1, l1, ld1) = b.cc_info(&alchemy, 0).expect("alchemy cc");
    let (ch2, cc2, l2, ld2) = b.cc_info(&eq, 0).expect("eq cc");
    assert_eq!((ch1, cc1, l1, ld1), (1, 16, false, false));
    assert_eq!((ch2, cc2, l2, ld2), (1, 17, false, false));

    // 3. start_learn wakes loop immediately and emits real CC 16 wiggle bytes
    let t_learn = Instant::now();
    b.start_learn(&alchemy, 0);
    let msg = ctrl_rx.recv_timeout(Duration::from_millis(500)).expect("learn wiggle CC");
    assert_eq!(msg[0], 0xB0, "must be CC ch 1: {msg:?}");
    assert_eq!(msg[1], cc1, "must wiggle CC {cc1}: {msg:?}");
    assert!(t_learn.elapsed() < Duration::from_millis(500));
    assert!(b.cc_info(&alchemy, 0).expect("info").3, "slot must be marked learned");
    b.stop_learn();
    while ctrl_rx.try_recv().is_ok() {}

    // 4. Cross-channel write to Channel EQ sends exact [0xB0, 17, 64]
    b.write(&eq, 0, 0.5);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got_eq = false;
    while Instant::now() < deadline {
        if let Ok(m) = ctrl_rx.recv_timeout(Duration::from_millis(100)) {
            if m == [0xB0, cc2, 64] {
                got_eq = true;
                break;
            }
        }
    }
    assert!(got_eq, "cross-channel CC {cc2}=64 missing");

    // 5. After scan interval, learned plugin appears in active_logic
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if b.view().active_logic.contains(&alchemy) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(b.view().active_logic.contains(&alchemy), "learned plugin missing from active_logic");

    // 6. MIDI notes arrive on CoreMIDI "synthexis notes" AND native host queue
    b.notes(&[(0, 64, 110), (0, 64, 0)]);
    let mut got_midi = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while (!got_midi.contains(&[0x90, 64, 110]) || !got_midi.contains(&[0x80, 64, 0])) && Instant::now() < deadline {
        if let Ok(bytes) = notes_rx.recv_timeout(Duration::from_millis(100)) {
            for msg in bytes.chunks_exact(3) {
                got_midi.push([msg[0], msg[1], msg[2]]);
            }
        }
    }
    assert!(got_midi.contains(&[0x90, 64, 110]), "note on missing: {got_midi:?}");
    assert!(got_midi.contains(&[0x80, 64, 0]), "note off missing: {got_midi:?}");

    let mut host_notes = Vec::new();
    midi::drain_host_notes(|ch, note, vel| host_notes.push((ch, note, vel)));
    assert_eq!(host_notes, vec![(0, 64, 110), (0, 64, 0)]);

    let _ = std::fs::remove_dir_all(&tmp);
}
