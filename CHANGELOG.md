# Changelog

synthexis for FL Studio, Ableton Live 12 and Logic Pro on macOS (Apple Silicon): VST3, CLAP and Audio Unit. Downloads on the [releases page](https://github.com/smashburger-dev/synthexis/releases).

## 0.2.2 (2026-12-27)

Fixes text input focus inside Logic Pro and Ableton Live 12, completes live end-to-end verification in both DAWs, improves Logic Learn UX, removes the broken Logic Lua script, and adds cross-DAW stock plugin parameter class fallbacks.

Fixed:
- **Keyboard shortcut hijacking in DAWs** (`editor.rs`): adds `SynthexisKeyProxy` (`NSTextView` subclass) that claims `firstResponder` while typing in the sentence field so Logic Pro and Ableton Live shortcuts do not intercept keystrokes (`m`, `x`, `s`, `a`, `c`, Space).
- **Logic Pro discovery, Learn UX and CC output** (`logic.rs`, `edges.rs`, `fingers.rs`, `fingers/graph.rs`, `head_ui.rs`, `sentence.rs`, `i18n.rs`): stores parameter `index` on `NodeTarget::Param`, shows `Bind CC` and the `Cmd+L` / Keep Both (`Beide behalten`) guide on pending and active unlearned routes across the strip, Hands, Finger, and Head views, bumps Learn duration to 6000 ms, and logs CC-out summaries.
- **Removed obsolete Logic Lua device script** (`plugin/install.sh`, `plugin/release/install.command`, `plugin/release/pack.sh`): stops copying and packaging `logic/synthexis.device/config.lua`.
- **Ableton Live 12 Remote Script ports and idle copy** (`plugin/live/synthexis_bridge/__init__.py`, `i18n.rs`, `sentence.rs`): declares `port_name="synthexis"` and `mac_name="synthexis"` on both `inport` and `outport`, updates `ableton_no_answer` to note loading `synthexis` on a track first, and adds `ableton_click_plugin` (`"Click a device in Ableton"` / `"Klicke in Ableton ein Gerät an"`).
- **Cross-DAW stock plugin class fallbacks** (`plugin/parser/src/resolve.rs`): adds ordered fallback tiers when an exact parser class is absent (`fx.mix` -> `fx.reverb.mix` / `fx.delay.mix` / `fx.mod.mix`, `pitch` -> `osc.pitch` / `fx.pitch` / `osc.fine`, `env.decay` <-> `fx.reverb.decay`, `filter.cutoff` <-> `fx.eq.freq` / `fx.tone`, `filter.resonance` <-> `fx.eq.q`, `lfo.rate` <-> `fx.mod.rate`, `lfo.amount` <-> `fx.mod.depth` / `mod.amount`, `amp.gain` <-> `osc.level` / `fx.eq.gain`). Specific effect mixes never widen to generic `fx.mix`.

Verified live:
- **Ableton Live 12.4.17 Trial** (`probes/ableton-live/RESULT.md`): `protocol 5` handshake, open-project Plugin Picker (`A-Reverb`, `B-Delay`), 33 Reverb parameters fetched in `170 ms`, typing without shortcut hijacking, ParamSense (`26 labelled, 7 by param-sense, 218.6 ms`), `55 ms` parser resolution, and live cross-track writes (`Reverb / Decay` driven from default to `5.07 s` -> `3.88 s`).
- **Logic Pro 12.4** (`probes/logic-osc/RESULT.md`): AUv2 camera relay at `30 fps` (`0 dropped`), live CC output on `"synthexis control"`, `TouchOSC` Bonjour probe documented.

Changed:
- **README** (`README.md`): simplifies the DAW support table and updates the Ableton Live 12 and Logic Pro setup instructions.

## 0.2.1 (2026-12-27)

Fixes Logic Pro camera relay, speeds up camera and plugin startup, pre-checks camera permission for `synthexis.app` during install, and hardens the Ableton Live 12 bridge.

Fixed:
- **Logic Pro camera relay** (`cam_relay.rs`, `camera.rs`, `lib.rs`, `main.rs`): adds `.relay-request` trigger file, installed-helper path detection, singleton check, and `open -n -g -a` so LaunchServices dropping `--camera-relay` can no longer launch the standalone GUI instead of the relay server. Calls `set_nonblocking(false)` on accepted Unix sockets (macOS inherits `O_NONBLOCK` from the listener, which dropped the first 1280x720 preview at 8 KiB). Retries relay connection and permission status changes without bailing out to `NO_HOST_ACCESS`. Raises `MAX_FRAME` to 32 MB, scales 1080p socket previews to 1280x720, and skips duplicate CoreML loading inside the Logic AU host.
- **Ableton Live 12 Remote Script and CoreMIDI retry** (`plugin/live/synthexis_bridge/bridge.py`, `test_bridge.py`, `fl.rs`): compares devices with `==` instead of `is` for Boost.Python wrappers, emits `hello` in `port_settings_changed()` and `refresh_state()`, adds `receive_midi_chunk()` and a bounded SysEx deframer, lowers `PAGE_MAX` to 4000 bytes, adds recursive rack/chain/name listeners, keeps multiple instruments on one track unique, matches `"synthexis (VST3)"` as self, cleans up gestures on write errors, and retries occupied CoreMIDI ports every 2 s in `fl.rs`.

Changed:
- **Faster startup** (`engine/mod.rs`, `editor.rs`, `engine/camera.rs`, `cam_relay.rs`): adds a `Condvar` demand wakeup so opening the plugin window wakes the camera thread immediately instead of waiting up to 250 ms. Replaces deprecated `AVCaptureDevice::devices()` scanning with `defaultDeviceWithDeviceType_mediaType_position` for the built-in wide-angle camera. Warms up relay capture and perception in parallel with the client handshake, sleeps 5 ms while waiting for the first relay client, and polls `UnixStream::connect` every 25 ms.
- **Installer permission pre-check** (`install.command`, `install.sh`, `main.rs`, `lib.rs`): runs `synthexis.app --request-camera-permission` (backed by `.permission-request`) during install so Logic Pro opens without an extra camera prompt. FL Studio and Ableton Live still bind macOS TCC camera permission to their own app bundles and ask once per DAW.

## 0.2.0 (2026-12-27)

Support for FL Studio, Ableton Live 12 and Logic Pro, read-only `mmap` and Accelerate runtime, full 1280x720 camera preview, and parser v13.

Added:
- **Logic Pro bridge** (`logic.rs`, `plugin/logic/synthexis.device/config.lua`): loads all 87 Logic Pro stock plug-ins (1,744 controls from `logic_stock.tsv`) and third-party plugins from `known.tsv` into grouped picker columns (Logic Instruments, Logic Effects, Audio Units). Opens `"synthexis control"` (76 safe CCs per channel, 1,216 slots persisted in `logic_cc.json`) and `"synthexis notes"`, with a 3.5 s Learn/wiggle button on every parameter route and Pong parameter wall.
- **Logic camera relay** (`cam_relay.rs`, `xtask/src/app_bundle.rs`): because Logic's `AUHostingServiceXPC` declares no `NSCameraUsageDescription`, `synthexis.app --camera-relay` runs headlessly with camera access and streams signals, hand/face overlays and 1280x720 previews over a local Unix socket.
- **Ableton Live 12 Remote Script** (`plugin/live/synthexis_bridge/`): Python 3.11 Control Surface speaking protocol 5 (`"host": "ableton"`). Walks Master, tracks, return tracks and nested rack chains, reports `"ableton:<class_name>"` so all 71 stock device labels apply, uses `original_name` for stock parameters, tracks device focus, writes values with `begin_gesture()`/`end_gesture()` and skips `synthexis`.
- **Native MIDI output & shared note port**: in Ableton and Logic modes, MIDI parts send notes both over the `"synthexis notes"` CoreMIDI port and directly out of the plugin's `process()` audio callback via a lock-free queue.
- **DAW auto-detection and Settings override** (`host.rs`, `settings.rs`): detects FL Studio, Ableton Live or Logic Pro from the hosting bundle/process, with an `Auto | FL | Live | Logic` switch in Settings.
- **Release packager** (`plugin/release/pack.sh`) and updated installers (`plugin/install.sh`, `plugin/release/install.command`) placing `synthexis.app`, the Ableton Remote Script and the Logic MIDI Device Script alongside VST3, CLAP, AU, models and the FL bridge.

Changed:
- **Parser runtime (`SXQ8v2` `mmap` + `cblas_sgemm`/`cblas_sgemv`)** (`plugin/parser/src/nn.rs`, `decoder.rs`, `lib.rs`): 64-byte-aligned read-only memory-mapped binary cache keeps Q8_0 encoder weights, Q8_0 token embeddings and F32 decoder 2D weights file-backed with zero heap copies. On macOS, linear layers call Apple Accelerate's `cblas_sgemm` (encoder) and `cblas_sgemv` (decoder) with NEON Q8_0 dequantization, a static 65,536-entry f16 LUT, zero-copy `gelu_gate`, and zero-alloc `Decoder::step`. Heterogeneous ensembles sharing the same tokenizer and width now load together.
- **ParamSense `mmap`, compact label table and stock lookup** (`sense.rs`): `weights.f16.bin` is memory-mapped read-only instead of copied twice into heap memory, feature extraction reuses scratch buffers, `known.tsv` uses a sorted arena with interned class ids, and `"ableton:"`/`"logic:"` keys resolve before stripping the prefix for unlabelled parameters.
- **Parser v13** (`tools/mapping/augment_v13.py`, `train_parser.py`, `rules.py`, `rules.rs`): 3-seed Q8_0 ensemble (`p-v13-s0,s1,s2`, two `mmbert-small-de-en-32k`, one `mmbert-small-dapt1`) trained 16,000 steps with multi-split checkpoint selection (`dev,dev_s5,dev_s6,dev_s7,dev_s8`), masked label smoothing (0.05), symmetric R-Drop (0.5), 1x balanced v12 augmentation and 5,860 new leak-checked EN/DE rows (`ratio < 0.60`, zero shared 6-grams) covering oscillator-letter disambiguation (`Osc A/B/C`) with 3-4-target alternating fan-outs, paired XY routes, drum rolls and `mode:step`/arp jumps. Adds dev-gated decode rules `dedup` and `nopatval`. `assistant.rs` defaults to `p-v13-s0..s2` with fallback to v12 and v11.
- **Full 1280x720 camera preview and leaner UI** (`camera.rs`, `cam_relay.rs`, `editor.rs`, `midi.rs`, `backdrop.rs`): keeps native 1280x720 preview resolution (also over the Logic Pro camera relay) using pre-allocated chunked RGBA swizzling, `ColorImage::from_rgba_premultiplied`, cached camera status (500 ms), skeleton-gated `binds_on()`, `Player::key()`, and 20 Hz idle backdrop repaints.
- **Installers and docs**: installers check running processes for FL Studio, Logic Pro and Ableton Live before replacing bundles and download parser v13 (about 320 MB). `README.md` trimmed for readability and updated for all three DAWs.

Measured on M1 Pro (16 GB, release, v0.2.0 with parser v13 vs 0.1.5/v11):
- App warm load (`LOADPROBE all_ms`): `218 ms` -> `46-47 ms` (4.6x faster).
- Parser load (`LOADPROBE parser_ms`): `220 ms` -> `44-46 ms` (4.8x faster).
- Parser footprint (`MEMPROBE` cycle 1 `with_parser_mb`): `370.5 MB` -> `50.7 MB` (7.3x lower).
- Labels footprint (`with_labels_mb`): `438.2 MB` -> `56.7 MB` (7.7x lower; ParamSense delta `+6.0 MB`).
- Parser inference (200 dev sentences, `threads=2`): median `81.5 ms` -> `33.6 ms`, p95 `152.1 ms` -> `71.0 ms`, max `87.6 ms`.
- Parser 9-dev-set mean `route_edit`: `0.7761` (v11 Q8_0) -> `0.7792` (v12-3) -> `0.7818` (v13-3).
- Parser eval exact match (`gold-routes.v12.json`, old gold): `66/102` (64.7 %) -> `75/102` (v12-3) -> `76/102` (74.5 %, v13-3).
- Parser eval exact match (`gold-routes.json`, Gold 17/18 updated): `71/102` (v11) -> `78/102` (v12-3) -> `79/102` (77.5 %, v13-3).
- Parser calibration exact match (1x aug de-overfitted): `34/51` (v11) -> `49/51` (v12-3, 2x aug) -> `45/51` (88.2 %, v13-3).

## 0.1.5 (2026-12-25)

Security dependency updates for the macOS plug-ins (VST3, CLAP, AU) and repo tooling. No change to features, routes, or host behavior.

Changed:
- Vendored `nih-plug` optional dependency `rtrb` updated from `0.2.2` (`0.2.3` locked) to `0.3.6` to fix `RUSTSEC-2026-0274` (double-free / use-after-free in `ReadChunk::commit`).
- `serde_json` updated from `1.0.154` to `1.0.157` across `plugin/`, `probes/fl-resize/`, and `probes/fl-camera-plugin/` (`RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`, `RUSTSEC-2026-0659`).
- `rustix` updated from `1.1.5` to `1.1.6`/`1.1.7` in `probes/fl-camera-plugin/` (`RUSTSEC-2026-0486` / `GHSA-jh2m-fhpj-3vr7`), and `probes/fl-camera-plugin/` now patches `nih-plug` to the vendored copy.
- `filelock` updated from `4.2.4` to `4.7.0` in `probes/coreml-student-latency/uv.lock`.
- Plugin version bumped from `0.1.4` to `0.1.5` so the Audio Unit, VST3, CLAP, and startup log identify the rebuilt binaries.

Updating from 0.1.4: quit FL Studio and Logic Pro and run `install.command` again.

## 0.1.4 (2026-11-14)

First steps toward Logic Pro and Ableton Live ([docs/host-support.md](docs/host-support.md), [probes/logic-au](probes/logic-au/RESULT.md)).

Changed:
- synthexis also builds as an Audio Unit (`synthexis.component`, type `aumu`), the format Logic Pro loads. It passes Apple's `auval`. Both installers put it in `~/Library/Audio/Plug-Ins/Components` and refuse to replace it while Logic runs.
- The VST3 declares a MIDI input, because Live 12 refuses a VST3 instrument without one. synthexis ignores incoming MIDI.
- Before it asks for the camera, synthexis checks whether the host declares camera use. Logic 12.4 does not, so synthexis shows a message instead of asking, which could crash the host. Access granted earlier still works.
- Kontakt, Kontakt 5, 7 and 8 and Quanta 2 keep their labels. Their parameters are named `#000`, `#001` and so on, and synthexis read each of those 5,122 lines as the start of a new plugin.
- The code version goes from 0.1.2 to 0.1.4; 0.1.3 was only a label update and never set in the code. The plugin now takes its version from `Cargo.toml`, and the log line at start says the real version instead of "v0.1.0".

Known limits:
- synthexis has not been opened in Logic or Live yet.
- The VST3 with the new MIDI input has not been checked again in FL Studio.

## 0.1.3 (2026-11-13)

Labels for the stock plugins of Ableton Live and Logic Pro, ready for the bridges that will report their names ([probes/ableton-stock](probes/ableton-stock/RESULT.md), [probes/logic-stock](probes/logic-stock/RESULT.md)).

Changed:
- 71 Ableton Live devices carry hand-made labels for 2,421 parameters: 47 audio effects (8 of them legacy), 12 instruments, 8 MIDI effects and the 4 racks. The names are the ones a Live remote script reads (`DeviceParameter.original_name`), taken from the parameter banks in Live's own control surface scripts and checked against the Live 12.4 Reference Manual.
- 87 Logic Pro 13 plug-ins carry hand-made labels for 1,744 controls: 64 effects (7 MIDI plug-ins among them) and 23 instruments, named as in Apple's Logic Pro 13 User Guide.
- Both sit in the label table as `ableton:<device class>` and `logic:<plug-in>`, so a third-party plugin called "Reverb" or "Compressor" keeps its own labels. Every existing label stays as it was. The table grows from 943 to 1,101 plugins.

Known limits:
- No Live or Logic bridge reads these names yet; until one does, the labels are not used.
- 124 Live parameter names come only from 12.0 or 12.1 scripts for devices that Live 12.4 changed (Wavetable, Reverb, Delay, Drum Sampler, Chorus-Ensemble); they may be gone in 12.4. Max for Live devices, External Audio Effect, External Instrument, Spectrum and Tuner have no labels.
- The Logic names are the guide's control labels; the names Logic uses for automation can differ. Noise Gate, Scripter, the metering, legacy and surround plug-ins have no labels, and ES2 has only 16.

## 0.1.2 (2026-11-13)

FL Studio stock plugins work as route targets. Measured in FL Studio 2026 on 109 stock plugins ([probes/fl-stock-plugins](probes/fl-stock-plugins/RESULT.md)).

Changed:
- A sentence that names a plugin now binds that plugin. Before, synthexis resolved every sentence on the picked plugin, FL's focus or the pin: "spread my right fingers to open the filter on Fruity Filter", typed while Fruity Blood Overdrive had focus, gave `Fruity Blood Overdrive / Post filter`. Now the picker moves to Fruity Filter and the route goes to `Cutoff frequency`. The pin stays as it was, and the next plugin you click in FL takes the picker back.
- 56 stock effects carry hand-made labels for 675 parameter names, among the effects Fruity Reeverb 2, Delay 3, Filter, Limiter, Parametric EQ 2, LuxeVerb, Maximus and Gross Beat. The label table grows from 887 to 943 plugins. Pure dry levels count as "other", so "open the reverb" raises Wet level, not Dry level.
- The picker hides parameters whose names are control characters. FL Slayer, WASP, WASP XT and Fruity LSD report such names and ignore every write.

Known limits:
- Stock synths and the large racks (Sytrus, Harmor, Fruity Love Philter, Delay Bank and others) have no labels yet; synthexis guesses their parameters from the names. The paid label run waits for the Baseten deployment `muse-spark-open-1026`, which is deactivated.
- 7 of 106 stock plugins with parameters do not take every write; the list is in the [README](README.md#stock-plugins).
- Patcher, Wave Traveller and Soundgoodizer expose no parameters to FL scripts, so no route reaches them.
- A route on a stock plugin has not yet been played with a real hand in front of the camera. Every step after the camera is measured.
- Logic Pro and Ableton Live are not supported yet ([docs/host-support.md](docs/host-support.md)).

Updating from 0.1.1: quit FL Studio and run `install.command` again.

## 0.1.1 (2026-11-05)

- Recorded automation no longer stutters on playback. synthexis wrote a parameter on every camera frame that changed it, up to 30 points a second, hand jitter included. Now every value goes out on the 128 steps of a MIDI CC and only after it moved a full step, as from a hardware knob: a hand held still writes nothing, and a full sweep writes at most 128 points.

Built from commit 5c9852e.

## 0.1.0 (2026-11-05)

First release, the hackathon build: camera inside the plugin, routes from English and German sentences, the plugin picker that follows FL's focus, MIDI parts per finger, the head section, Pong, presets and profiles.

Built from commit 62f2287.
