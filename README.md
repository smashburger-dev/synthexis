<h1 align="center">synthexis</h1>

<p align="center"><b>Play the plugins you already own with your hands, fingers, face and head.</b></p>

<p align="center">
  <img alt="Winner: Best Creative Build, Meta Global AI Developer Hackathon 2026" src="https://img.shields.io/badge/Winner-Best_Creative_Build-0866FF?style=for-the-badge&logo=meta&logoColor=white">
  <a href="https://www.youtube.com/watch?v=EbNaVOHnnvo"><img alt="Watch the demo on YouTube" src="https://img.shields.io/badge/Watch_the_demo-YouTube-FF0000?style=for-the-badge&logo=youtube&logoColor=white"></a>
</p>

<p align="center">
  <a href="https://github.com/smashburger-dev/synthexis/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/smashburger-dev/synthexis?style=flat-square&label=release"></a>
  <img alt="macOS on Apple Silicon" src="https://img.shields.io/badge/macOS-Apple_Silicon-111111?style=flat-square&logo=apple&logoColor=white">
  <img alt="Plugin formats VST3, CLAP and Audio Unit" src="https://img.shields.io/badge/plugin-VST3_%7C_CLAP_%7C_AU-555555?style=flat-square">
  <img alt="Runs offline" src="https://img.shields.io/badge/runs-offline_on_your_Mac-2E7D32?style=flat-square">
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/license-MIT-1565C0?style=flat-square"></a>
</p>

<p align="center">
  <a href="https://www.youtube.com/watch?v=EbNaVOHnnvo"><img src="docs/img/hero.png" alt="The synthexis window showing the mirrored camera with Pong projectiles, plugin picker, sentence field, preset picker and profiles" width="100%"></a>
</p>
<p align="center"><sub>Click the picture for the demo video.</sub></p>

Serum 2 has 2,622 parameters, and a mouse moves one at a time. synthexis turns your Mac camera into the controller. Open your fist to swell reverb, show two fingers to switch hi-hats to a trap roll, open your mouth to open a filter, or point to fire Pong projectiles that hit walls and trigger chords.

synthexis has no synth of its own. It drives instruments and effects in FL Studio, Ableton Live 12 and Logic Pro from plain English or German sentences like "when I spread my fingers, open the filter", offline on Apple Silicon.

## Download and setup

**[Download synthexis for macOS (Apple Silicon)](https://github.com/smashburger-dev/synthexis/releases/latest)**. Quit FL Studio, Ableton Live and Logic Pro, unzip, and double-click `install.command` (if macOS blocks it, right-click and choose Open). It installs VST3, CLAP, AU, the camera relay app, local models and all three DAW bridges, then downloads the sentence parser once (about 320 MB).

- **FL Studio:** add synthexis from the plug-in list and allow camera access. The bridge links automatically.
- **Ableton Live 12:** in Settings > Link, Tempo & MIDI, select Control Surface `synthexis_bridge` with Input and Output `synthexis`, then load synthexis as a VST3 instrument.
- **Logic Pro:** load synthexis as an AU Instrument. `install.command` pre-checks camera permission for `synthexis.app` so Logic opens without an extra prompt. On any parameter route, press `Cmd+L` in Logic, click a knob, then click Learn in synthexis.

Binaries are ad-hoc signed, not notarized; `install.command` clears the quarantine flag. History: [CHANGELOG.md](CHANGELOG.md). Building from source: [plugin/README.md](plugin/README.md).

## DAW support

| | FL Studio | Ableton Live 12 | Logic Pro |
|---|---|---|---|
| Plugin format | VST3, CLAP | VST3 | Audio Unit (`aumu`) |
| Camera | inside plugin | inside plugin | via `synthexis.app` camera relay |
| Plugin & focus sync | automatic (device script) | automatic (Remote Script) | catalog picker (87 stock + Audio Units) |
| Parameter automation | direct REC events | Remote Script gestures (`begin`/`end_gesture`) | MIDI CC via `Cmd+L` Learn button |
| Stock plugin labels | 56 effects, 99/106 writable ([probe](probes/fl-stock-plugins/RESULT.md)) | 71 devices, 2,421 params ([probe](probes/ableton-stock/RESULT.md)) | 87 plug-ins, 1,744 controls ([probe](probes/logic-stock/RESULT.md)) |
| MIDI parts | direct to any channel | `"synthexis notes"` + plugin MIDI out | `"synthexis notes"` + plugin MIDI out |
| Status | tested in FL Studio 2026 | Remote Script + MIDI built | AU + camera relay + Learn built |

In every DAW, the 32 `Signal 1..32` macro parameters can also be automated directly. Override DAW detection in Settings (`Auto | FL | Live | Logic`).

## What you can play

- **57 live signals:** 21 per hand (openness, fist, finger extension and tilt, spread, x/y/depth, pinch, speed, roll, finger count, 5-bit shape), hand distance, 9 face/head signals (mouth, smile, eyes, yaw/pitch/roll) and 5 object signals.
- **1,101 labelled plugins + ParamSense:** ships labels for FL Studio, Ableton Live 12, Logic Pro and third-party plugins. Unknown plugins are classified on load in about 80 ms.
- **Pong:** point to shoot projectiles across the camera frame; 4 walls trigger MIDI parts or ramp/position/toggle parameters.
- **MIDI parts:** 1 to 8 bar clips, chords or single notes in 9 scales × 12 roots, triggered by fingers or signals (Gate, Latch, Once).
- **Profiles 1, 2, 3:** save complete setups inside the project.

## Models and benchmarks

Three Meta models produced the training data offline; none runs while you play.

| Meta teacher | Role |
|---|---|
| SAM 3.1 | pixel masks for 47,367 frames across 7 classes |
| SAM 3D Body | 3D hand keypoints for occlusions, fists and left/right labels |
| Muse Spark Open | parameter labels for 885 AU + 405 VST3 plugins and EN/DE glossary |

Five local models run offline on Apple Silicon:

| Model | Job | Size | Speed |
|---|---|---:|---|
| seg student | person, face, hands, object masks | 1.51M | 0.55 ms |
| hand student | 21 keypoints, 5 fingers, side | 1.57M | 0.40 ms/hand |
| face student | mouth/eyes fallback | 1.51M | 0.34 ms |
| ParamSense ps-v2 | classifies any parameter name | 16.1M | ~80 ms / 2,600 params |
| parser v13 | sentence to routes | 2x mmBERT-small (de-en-32k) + 1x dapt1, Q8_0 mmap | 33.6 ms median |

The parser and ParamSense read weights straight from 64-byte-aligned read-only `mmap` files (`SXQ8v2` and `weights.f16.bin`) with zero heap copies. On Apple Silicon, encoder layers use `aarch64` NEON Q8_0 dequantization, a 65,536-entry f16 lookup table and Accelerate `cblas_sgemm`; the decoder runs zero-allocation steps with `cblas_sgemv`, while the camera preview stays at native 1280x720.

### v0.2.0 gains on M1 Pro (16 GB, release)

| Metric | v0.1.5 (v11) | v0.2.0 (v13) | Gain |
|---|---:|---:|---:|
| App warm load (`LOADPROBE`) | 218 ms | 46 to 47 ms | 4.6x faster |
| Parser load (`LOADPROBE`) | 220 ms | 44 to 46 ms | 4.8x faster |
| Parser dirty RAM (cycle 1) | 370.5 MB | 50.7 MB | 7.3x lower |
| Parser + labels dirty RAM | 438.2 MB | 56.7 MB | 7.7x lower |
| Parser inference (`threads=2`, med / p95) | 81.5 / 152.1 ms | 33.6 / 71.0 ms | 2.4x faster |
| Real sentences exact match (old gold) | 66/102 (64.7 %) | 76/102 (74.5 %) | +9.8 pp |
| Real sentences exact match (updated gold) | 71/102 (69.6 %) | 79/102 (77.5 %) | +7.9 pp |
| Calibration exact match (real) | 34/51 (66.7 %) | 45/51 (88.2 %) | +21.5 pp |
| 9-dev-set mean `route_edit` | 0.7761 | 0.7818 | +0.0057 |
| Parser download size | 446 MB | 319 MB | -28 % |

### Perception and MIDI on M1 Pro (16 GB)

| Metric | Result |
|---|---|
| Camera to FL parameter | median 55 to 145 ms at 30 fps |
| Perception per frame | hands ready in 2.9 ms median (4.2 ms p95) |
| Left/right accuracy (S4) | 98.7 % |
| Five-finger exact match (S4) | 0.895 (before 20 s calibration) |
| ParamSense unseen vendors | 76.2 % top-1 |
| MIDI notes into FL | 16/16 recorded, 0.42 ms p95 |

```mermaid
xychart-beta
    title "Real sentences parsed exactly right, %"
    x-axis [v3, v5, v6, v7a, v9, v10, v11, v12, v13]
    y-axis "exact %" 0 --> 85
    bar [15, 15, 22, 31, 35, 48, 65, 74, 78]
```

Probes: [plugin-perception](probes/plugin-perception/RESULT.md), [finger-shapes](probes/finger-shapes/RESULT.md), [paramsense-v2](probes/paramsense-v2/RESULT.md), [fl-midi-notes](probes/fl-midi-notes/RESULT.md), [real-eval](probes/real-eval/RESULT.md), [completion-v11](probes/completion-v11/RESULT.md).

<details>
<summary>More screenshots</summary>

<p align="center">
  <img src="docs/img/head.png" alt="Head section with face boxes and a mouth route" width="80%">
</p>
<p align="center">
  <img src="docs/img/hands.png" alt="Hands section with two dithered hands and MIDI part slots" width="80%">
</p>
</details>

## Privacy

Camera frames never leave your Mac. Training recordings stay off this repository; published weights contain parameters only.

## License

Source code: [MIT](LICENSE). VST3 builds made with nih-plug's VST3 wrapper link GPLv3 bindings, so those binaries are distributed under GPLv3. SAM 3.1 and SAM 3D Body are used under the SAM License; the mmBERT encoder under MIT; the MobileNetV4 and MobileNetV3 backbones from timm under Apache 2.0.

The trained vision models in [`plugin/models/`](plugin/models/README.md) are released with the code. They build on timm backbones (Apache 2.0) and learned from SAM 3.1 and SAM 3D Body (SAM License; DINOv3 License for SAM 3D Body's backbone code) and MediaPipe Hand Landmarker (Apache 2.0), so those terms apply to the weights; the texts are in [`LICENSES/`](LICENSES). This project uses SAM 3.1, SAM 3D Body and DINOv3 by Meta. Required attributions: [docs/credits.md](docs/credits.md); licence review: [probes/licence-check](probes/licence-check/RESULT.md).

Built with Muse Spark Open: the parameter labels and the mapping models are trained on Muse Spark Open outputs under the Muse Model License.

One asset predates the hackathon: the parser's encoder is mmBERT-small (`jhu-clsp/mmBERT-small`, MIT, Marone et al. 2025) with its vocabulary trimmed to the 32,769 tokens English and German need. Noa made that trim on 2026-09-28 in an earlier project; the parser, its training and its runtime are new code in this repository.
