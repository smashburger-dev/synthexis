# Logic Pro 12.4 `TouchOSC.bundle` OSC Probe: Result

Measured on 2026-12-27, macOS 27 (Apple Silicon M1 Pro), Logic Pro 12.4 (`com.apple.logic10`, `MAControlSurfacePlugIns-6706`).

## Summary

- Logic Pro 12.4 does expose its own OSC server on `UDP *:7000` (dual-stack IPv6 socket), advertised over Bonjour as `MacBook Pro von Noa._osc._udp.local.` with TXT record `AppleLogic=LogicProX mfk=1`.
- Advertising `_osc._udp.local.` on UDP port `9000` under five candidate names (`TouchOSC LogicPad`, `LogicPad`, `LogicTouch`, `iPad [TouchOSC]`, `TouchOSC (iPad)`) did **not** trigger Logic Pro's automatic control surface prompt and produced `0` packets, even after invoking `Bedienoberflächen-Setup > Neu > Automatische Installation`.
- Sending raw OSC messages (`/ping`, `/1/trackname`, `/1/play`, `/3/mInsertEdit/1/1`, `/3/page+`, `/3/page-`, `/5/page+`, `/5/page-`) directly to `127.0.0.1:7000`, `192.168.178.38:7000`, and `[::1]:7000` returned `0` packets.
- Adding `TouchOSC` manually in Logic's `Installieren` window (`NSPanel`, `layer: 3`) was not automated because `cua-driver` reported `ax_window_unresolved` on that off-space panel (`y: -922`).
- Case A vs Case B (`--dual` with two Control Surface Groups + `Track Lock`) remains **untested** until `TouchOSC` is paired once in `Bedienoberflächen-Setup` (or its exact TouchOSC Mk1 Bonjour/handshake packet is captured).

## Additional Verified Findings During This Run

- Stale `config.lua` copies under `~/Music/Audio Music Apps/MIDI Device Scripts/synthexis/` and `~/Library/Application Support/MIDI Device Scripts/synthexis/` were removed.
- Inside Logic Pro 12.4, `synthexis` AUv2 ran stably via the camera relay at **`Camera on · 30 fps`** (`0 dropped`) and emitted live CCs (`logic: sent 141 CC(s) on "synthexis control"`).
- Prior hung Logic Pro instance (`PID 78814`) was stuck inside Apple SwiftUI `NSHostingView._willUpdateConstraintsForSubtree()` / `ViewGraphRootValueUpdater._sizeThatFits` on the "Neue Spur erzeugen" modal at 100% CPU (unrelated to `synthexis`).

## Commands

```bash
python3 probes/logic-osc/probe.py --selftest
python3 probes/logic-osc/probe.py --discover
python3 -u probes/logic-osc/probe.py --name "LogicPad" --port 9000 --listen --seconds 45
python3 -u probes/logic-osc/probe.py --listen --port 9000 --logic-host 127.0.0.1 --logic-port 7000 --select-insert 1 --seconds 8
```

## Raw Measurements

- `python3 probes/logic-osc/probe.py --discover`:
  - `Mac Studio (116) -> port 7200`
  - `MacBook Pro von Noa -> port 7000`
- `dns-sd -L "MacBook Pro von Noa" _osc._udp local.`:
  - `MacBook-Pro-von-Noa.local.:7000 (interface 15)`
  - `AppleLogic=LogicProX mfk=1`
- `lsof -nP -a -iUDP -p 83120`:
  - `Logic Pro 83120 UDP *:7000`
