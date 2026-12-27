# Logic Pro 12.4 `TouchOSC.bundle` OSC Probe

Tests whether Logic Pro's built-in, Apple-signed `TouchOSC.bundle` control surface provides:

1. Live project inventory (tracks `/1/trackname1..8`, insert slots `/3/insertname1..12`, instrument `/5/pluginname`).
2. Live parameter names and feedback values (`/3/parname1..16`, `/3/parval1..16`, `/5/parname1..24`, `/5/parval1..24`).
3. Direct `0.0..1.0` float control (`/3/par1..16`, `/5/par1..24`) with no `Cmd+L`.
4. **Case A vs Case B (cross-track):** whether two separate `TouchOSC` instances in separate Control Surface Groups with **Track Lock** enabled hold two different tracks/plugins simultaneously (Case A), or both follow Logic's global Selected Track (Case B).

## Commands

Offline self-test (OSC 1.0 codec, 4-byte padding edge cases, `#bundle`, UDP loopback, `dns-sd` availability):

```bash
python3 probes/logic-osc/probe.py --selftest
```

Discover `_osc._udp` services on `local.`:

```bash
python3 probes/logic-osc/probe.py --discover
```

Single instance (confirm Logic's "Add" control surface prompt once):

```bash
python3 probes/logic-osc/probe.py --listen --seconds 25
python3 probes/logic-osc/probe.py --select-insert 1
python3 probes/logic-osc/probe.py --page-next
python3 probes/logic-osc/probe.py --sweep /3/par1
```

Dual instance (test Case A vs Case B with two Control Surface Groups + Track Lock):

```bash
python3 probes/logic-osc/probe.py --dual --seconds 30
python3 probes/logic-osc/probe.py --dual --sweep-dual /3/par1 /3/par1
```

## What to record in `RESULT.md`

- Logic Pro version and macOS version.
- Whether Logic Pro prompted to add `"TouchOSC LogicPad"` automatically via Bonjour.
- Incoming OSC UDP port learned from Logic Pro and whether `--select-insert` / `--page-next` returned real plugin and parameter names.
- Whether `--sweep /3/par1` moved the live plugin knob without `Cmd+L` and returned `/3/parval1` feedback.
- Result of `--dual` with Track Lock on two different tracks (Case A vs Case B).
