# Ableton Live 12.4.17 Trial End-to-End Test: Result

Measured on 2026-12-27, macOS 27 (Apple Silicon M1 Pro, 16 GB RAM), Ableton Live 12.4.17 Trial (`com.ableton.live`, `PID 84643`), `synthexis v0.2.1 build=452bc9a` (VST3) via `cua-driver 0.86.0` (sessions `synthexis-daw-test` and `synthexis-ableton-e2e`). Logic Pro `PID 83120` stayed open and untouched throughout.

## Summary

| Check | Result | Measured Evidence |
| --- | --- | --- |
| CoreMIDI port timing | Confirmed | Before loading `synthexis` VST3 onto a track, Ableton's `Log.txt` listed only `synthexis control`, `synthexis notes` (from Logic Pro), and Logic's virtual ports. Immediately after loading VST3 `synthexis` onto Track `1 MIDI`, CoreMIDI exposed `SRC: synthexis`, `DST: synthexis`, and a second `SRC: synthexis notes` (shown in Live as `synthexis notes (Port 2)`). |
| Control Surface handshake | Pass | After setting `synthexis_bridge` Input and Output to `"synthexis"` in `Voreinstellungen > Tempo & MIDI`, `synthexis.log` logged `bridge: Ableton script answered, protocol 5` and Live logged `MidiRemoteScript 1 [Control Surface="synthexis_bridge" Input="synthexis" Output="synthexis"]` with zero Python errors. |
| Plugin Picker | Pass | Clicking `Plugin picker` in `synthexis/1-synthexis` listed only open-project Ableton devices: `Follow DAW focus`, `A-Reverb` (`Reverb FX 0`), and `B-Delay` (`Delay FX 0`). No 991-plugin list, no `synthexis` self-entry. |
| Cross-track parameter read | Pass | Selecting `Reverb FX 0` (`A-Reverb`) logged `picker: Reverb, Track 1000 slot 0 (pinned)` and `fl: 33 parameters of Reverb, Track 1000 slot 0 in 170 ms`. |
| Typing and shortcut isolation | Pass | Typing `"when i spread my left hand increase mix"` (39 chars including `m`, `x`, `s`, `a`, `c`, Space) entered every character cleanly (`editor: keyboard proxy active (NSTextView)`). Live transport remained stopped at `1. 1. 1` and Computer MIDI Keyboard stayed off. |
| Camera and perception | Pass (after TCC approval) | After user approved macOS Camera and Removable Volumes prompts: `camera authorizationStatus = authorized`, `FaceTime HD-Kamera`, `engine fps=30.3 dropped=0` initially and `~24.5-24.9 fps` (`dropped=0`) while Logic Pro AUv2 and Ableton Live VST3 ran simultaneously. |
| ParamSense and completion | Pass (after TCC approval) | `completion: labels and param-sense loaded in 37 ms`; `picker: classes for Reverb, Track 1000 slot 0 (ableton:Reverb): 26 labelled, 7 by param-sense, 218.6 ms`. |
| Parser resolution and Keep | Pass for `decay`, gap for `fx.mix` | `"when i turn my head change decay"` parsed in `55 ms` (`0.881`) and resolved to `head yaw -> Reverb / Decay Time` with no Logic `Bind CC` / `Cmd+L` UI. `"when i spread my left hand increase mix"` parsed in `118 ms` (`0.851`) to `T:param:fx.mix`, which returned `(no parameter)` because `#ableton:reverb` labels `dry/wet` as `fx.reverb.mix`. |
| Live cross-track writes | Pass | After clicking `Keep` on `head yaw -> Reverb / Decay Time`, Ableton's `A-Reverb` device rack showed `Reverb` `Decay` driven live from default to `5.07 s` and then `3.88 s` one second later, with zero errors in Ableton's `Log.txt`. Note: `writes_total` in `synthexis.log` stays `0` for cross-track writes because `writer.rs` only counts host plugin `sig_params`, while `fl::Bridge` sends Ableton/FL `rec` SysEx frames without logging or replying (`fl.rs:990-1003`). |

## Issues Found and Status

1. **Fixed — wrong idle copy in Ableton mode (`plugin/synthexis/src/i18n.rs`, `sentence.rs`):** added `ableton_click_plugin` (`"Click a device in Ableton"` / `"Klicke in Ableton ein Gerät an"`) and wired it in `Sentence::note_text` for `Host::Ableton`.
2. **Fixed — stale `config.lua` reference in release packer (`plugin/release/pack.sh`):** removed `$stage/logic/synthexis.device` directory creation and the `config.lua` copy.
3. **Open — `fx.mix` does not fall back to `fx.reverb.mix` on `#ableton:reverb`:** `dry/wet` is labelled `fx.reverb.mix` in `known.tsv`, whereas `"increase mix"` parses to `T:param:fx.mix` and resolves to `(no parameter)`.
4. **Dev-checkout note — Removable Volumes prompt:** in a dev checkout on an external SSD, `plugin/assistant/install.sh` symlinks `~/Library/Application Support/synthexis/{completion,parser}` to `/Volumes/SSD no8 Sounds 4TB/...`. Until macOS Removable Volumes permission is granted for a newly launched DAW, `synthexis-completion` and `synthexis-assistant` block inside kernel `__open()`. Release installs copy those files to the internal disk and are unaffected.

## Raw Log Extracts

```text
[1798386070.768] synthexis v0.2.1 build=452bc9a
[1798386070.773] bridge: starting in Ableton mode
[1798386070.773] host context available (api=Vst3)
[1798386070.774] midi-notes: "synthexis notes" port open
[1798386070.775] bridge: MIDI ports open (Ableton)
[1798386070.847] host declares camera use: true
[1798386307.355] bridge: Ableton script answered, protocol 5
[1798386473.612] picker: Reverb, Track 1000 slot 0 (pinned)
[1798386473.783] fl: 33 parameters of Reverb, Track 1000 slot 0 in 170 ms
[1798386489.864] editor: keyboard proxy active (NSTextView)
[1798388767.798] completion: labels and param-sense loaded in 37 ms
[1798388768.030] picker: classes for Reverb, Track 1000 slot 0 (ableton:Reverb): 26 labelled, 7 by param-sense, 218.6 ms
[1798388768.970] camera access granted=true
[1798388769.692] camera authorizationStatus = authorized
[1798388790.286] engine fps=30.3 pts_to_cb_ms med=61.2 p95=97.2 cb_to_feat_ms med=1.63 p95=1.98 frames=606 dropped=0
[1798388893.144] assistant: 0.851 118 ms "when i spread my left hand increase mix" -> I:map <route> S:hand.spread side:left T:param:fx.mix </route> | resolved on Reverb (33 params): left hand spread -> fx.mix (no parameter)
[1798388924.791] assistant: 0.881 55 ms "when i turn my head change decay" -> I:map <route> S:head.yaw T:param:env.decay </route> | resolved on Reverb (33 params): head yaw -> Reverb / Decay Time
[1798388960.941] engine fps=24.7 pts_to_cb_ms med=62.1 p95=80.1 cb_to_feat_ms med=1.63 p95=2.02 frames=5210 dropped=0
```

Ableton `Log.txt`:

```text
MidiRemoteScript 1 [Control Surface="synthexis_bridge" Input="synthexis" Output="synthexis"]
```
