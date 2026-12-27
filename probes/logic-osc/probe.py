#!/usr/bin/env python3
"""Logic Pro 12.4 TouchOSC.bundle OSC + Bonjour feasibility probe.

Zero external dependencies (Python 3 standard library + /usr/bin/dns-sd).

Tests whether Logic Pro's built-in TouchOSC.bundle control surface gives:
- live track / insert / instrument inventory,
- live parameter names and values,
- direct 0.0..1.0 float writes without Cmd+L,
- simultaneous cross-track control via two Control Surface Groups with Track Lock.
"""

from __future__ import annotations

import argparse
import math
import os
import pty
import re
import select
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, field
from typing import Any

DNS_SD = "/usr/bin/dns-sd"
SERVICE_TYPE = "_osc._udp"


# --- OSC 1.0 codec ----------------------------------------------------------


def _pad4(data: bytes) -> bytes:
    """Null-terminate and pad bytes to a 4-byte boundary (always >= 1 NUL)."""
    rem = (len(data) + 1) % 4
    pad = 0 if rem == 0 else (4 - rem)
    return data + b"\x00" * (1 + pad)


def _read_cstr(buf: bytes, off: int) -> tuple[str, int]:
    end = buf.find(b"\x00", off)
    if end == -1:
        raise ValueError(f"unterminated OSC string at offset {off}")
    s = buf[off:end].decode("utf-8", errors="replace")
    next_off = ((end + 1) + 3) & ~3
    return s, next_off


def encode_osc(address: str, *args: Any) -> bytes:
    """Encode an OSC 1.0 message supporting float32, int32, bool, and str."""
    if not address.startswith("/"):
        raise ValueError(f"OSC address must start with '/': {address!r}")
    out = bytearray(_pad4(address.encode("utf-8")))
    tags = bytearray(b",")
    payload = bytearray()
    for arg in args:
        if isinstance(arg, bool):
            tags.extend(b"f")
            payload.extend(struct.pack(">f", 1.0 if arg else 0.0))
        elif isinstance(arg, int):
            tags.extend(b"i")
            payload.extend(struct.pack(">i", arg))
        elif isinstance(arg, float):
            tags.extend(b"f")
            payload.extend(struct.pack(">f", arg))
        elif isinstance(arg, str):
            tags.extend(b"s")
            payload.extend(_pad4(arg.encode("utf-8")))
        else:
            raise TypeError(f"unsupported OSC argument type: {type(arg).__name__}")
    out.extend(_pad4(bytes(tags)))
    out.extend(payload)
    return bytes(out)


def encode_bundle(messages: list[bytes], timetag: int = 1) -> bytes:
    """Encode an OSC 1.0 #bundle packet."""
    out = bytearray(b"#bundle\x00")
    out.extend(struct.pack(">Q", timetag))
    for msg in messages:
        out.extend(struct.pack(">i", len(msg)))
        out.extend(msg)
    return bytes(out)


def decode_osc(data: bytes) -> list[tuple[str, list[Any]]]:
    """Decode an OSC 1.0 message or #bundle into [(address, [args...]), ...]."""
    if len(data) < 4:
        return []
    if data.startswith(b"#bundle\x00"):
        out: list[tuple[str, list[Any]]] = []
        off = 16  # "#bundle\0" (8) + timetag (8)
        while off + 4 <= len(data):
            (size,) = struct.unpack_from(">i", data, off)
            off += 4
            if size <= 0 or off + size > len(data):
                break
            out.extend(decode_osc(data[off : off + size]))
            off += size
        return out

    addr, off = _read_cstr(data, 0)
    if off >= len(data):
        return [(addr, [])]
    if data[off : off + 1] != b",":
        return [(addr, [])]
    tags, off = _read_cstr(data, off)
    args: list[Any] = []
    for tag in tags[1:]:
        if tag == "f":
            if off + 4 > len(data):
                break
            (val,) = struct.unpack_from(">f", data, off)
            args.append(val)
            off += 4
        elif tag == "i":
            if off + 4 > len(data):
                break
            (val,) = struct.unpack_from(">i", data, off)
            args.append(val)
            off += 4
        elif tag == "s":
            s, off = _read_cstr(data, off)
            args.append(s)
        elif tag == "b":
            if off + 4 > len(data):
                break
            (blen,) = struct.unpack_from(">i", data, off)
            off += 4
            args.append(data[off : off + blen])
            off += (blen + 3) & ~3
        elif tag == "T":
            args.append(True)
        elif tag == "F":
            args.append(False)
        elif tag == "N":
            args.append(None)
        elif tag == "d":
            if off + 8 > len(data):
                break
            (val,) = struct.unpack_from(">d", data, off)
            args.append(val)
            off += 8
        else:
            break
    return [(addr, args)]


# --- Bonjour helpers (/usr/bin/dns-sd) --------------------------------------


class BonjourAdvertiser:
    """Publishes `<name>._osc._udp.local.` via `/usr/bin/dns-sd -R`."""

    def __init__(self, name: str, port: int, service_type: str = SERVICE_TYPE) -> None:
        self.name = name
        self.port = port
        self.service_type = service_type
        self.proc: subprocess.Popen[bytes] | None = None

    def start(self) -> None:
        if not os.path.exists(DNS_SD):
            raise FileNotFoundError(f"{DNS_SD} not found")
        self.proc = subprocess.Popen(
            [DNS_SD, "-R", self.name, self.service_type, "local", str(self.port)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def stop(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=1.0)
        self.proc = None

    def __enter__(self) -> BonjourAdvertiser:
        self.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.stop()


def discover_osc_services(timeout_s: float = 2.0) -> list[tuple[str, int]]:
    """Browse `_osc._udp` on `local.` via a pty (dns-sd buffers stdout) and resolve ports."""
    if not os.path.exists(DNS_SD):
        return []
    master, slave = pty.openpty()
    browse = subprocess.Popen(
        [DNS_SD, "-B", SERVICE_TYPE, "local."],
        stdout=slave,
        stderr=slave,
        close_fds=True,
    )
    os.close(slave)
    buf = b""
    deadline = time.monotonic() + timeout_s
    try:
        while time.monotonic() < deadline:
            rlist, _, _ = select.select([master], [], [], 0.1)
            if not rlist:
                continue
            try:
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                buf += chunk
            except OSError:
                break
    finally:
        browse.terminate()
        try:
            browse.wait(timeout=1.5)
        except subprocess.TimeoutExpired:
            browse.kill()
        os.close(master)

    names: list[str] = []
    for line in buf.decode("utf-8", errors="replace").splitlines():
        if " Add " in line and SERVICE_TYPE in line:
            parts = line.strip().split(SERVICE_TYPE + ".")
            if len(parts) >= 2:
                inst = parts[1].strip()
                if inst and inst not in names:
                    names.append(inst)

    resolved: list[tuple[str, int]] = []
    for inst in names:
        port = _resolve_service_port(inst, timeout_s=1.0)
        if port is not None:
            resolved.append((inst, port))
    return resolved


def _resolve_service_port(instance: str, timeout_s: float = 1.0) -> int | None:
    master, slave = pty.openpty()
    proc = subprocess.Popen(
        [DNS_SD, "-L", instance, SERVICE_TYPE, "local."],
        stdout=slave,
        stderr=slave,
        close_fds=True,
    )
    os.close(slave)
    buf = b""
    deadline = time.monotonic() + timeout_s
    try:
        while time.monotonic() < deadline:
            rlist, _, _ = select.select([master], [], [], 0.1)
            if not rlist:
                continue
            try:
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                buf += chunk
            except OSError:
                break
            m = re.search(r"can be reached at \S+:(\d+)", buf.decode("utf-8", errors="replace"))
            if m:
                return int(m.group(1))
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=1.0)
        except subprocess.TimeoutExpired:
            proc.kill()
        os.close(master)
    return None


# --- State tracking & endpoint ----------------------------------------------


@dataclass
class LogicSnapshot:
    tracks: dict[int, str] = field(default_factory=dict)
    inserts: dict[int, str] = field(default_factory=dict)
    insert_plugin: str = ""
    insert_page: str = ""
    insert_parnames: dict[int, str] = field(default_factory=dict)
    insert_parvals: dict[int, str] = field(default_factory=dict)
    inst_plugin: str = ""
    inst_page: str = ""
    inst_parnames: dict[int, str] = field(default_factory=dict)
    inst_parvals: dict[int, str] = field(default_factory=dict)
    selected_track: str = ""
    msg_count: int = 0

    def update(self, addr: str, args: list[Any]) -> str:
        """Record an incoming OSC message and return a short category tag."""
        self.msg_count += 1
        val = args[0] if args else ""
        sval = str(val)

        m = re.fullmatch(r"/1/trackname(\d+)", addr)
        if m:
            self.tracks[int(m.group(1))] = sval
            return "track"
        if addr == "/1/trackname":
            self.selected_track = sval
            return "track"

        m = re.fullmatch(r"/3/insertname(\d+)", addr)
        if m:
            self.inserts[int(m.group(1))] = sval
            return "insert"
        if addr in ("/3/pluginname", "/2/plugname"):
            self.insert_plugin = sval
            return "insert_plugin"
        if addr in ("/3/page#", "/2/page#"):
            self.insert_page = sval
            return "insert_page"
        m = re.fullmatch(r"/3/parname(\d+)", addr)
        if m:
            self.insert_parnames[int(m.group(1))] = sval
            return "insert_parname"
        m = re.fullmatch(r"/3/parval(\d+)", addr)
        if m:
            self.insert_parvals[int(m.group(1))] = sval
            return "insert_parval"
        if addr == "/5/pluginname":
            self.inst_plugin = sval
            return "inst_plugin"
        if addr == "/5/page#":
            self.inst_page = sval
            return "inst_page"
        m = re.fullmatch(r"/5/parname(\d+)", addr)
        if m:
            self.inst_parnames[int(m.group(1))] = sval
            return "inst_parname"
        m = re.fullmatch(r"/5/parval(\d+)", addr)
        if m:
            self.inst_parvals[int(m.group(1))] = sval
            return "inst_parval"
        return "other"

    def summary(self, label: str) -> str:
        lines = [f"=== {label} (msgs={self.msg_count}) ==="]
        if self.selected_track:
            lines.append(f"Selected track: {self.selected_track}")
        if self.tracks:
            ts = ", ".join(f"{k}:{v}" for k, v in sorted(self.tracks.items()) if v)
            lines.append(f"Tracks: {ts or '(empty)'}")
        if self.inserts:
            ins = ", ".join(f"{k}:{v}" for k, v in sorted(self.inserts.items()) if v)
            lines.append(f"Inserts: {ins or '(empty)'}")
        if self.insert_plugin or self.insert_parnames:
            lines.append(f"Insert plugin: {self.insert_plugin or '?'} (page {self.insert_page or '?'})")
            for idx in sorted(self.insert_parnames):
                name = self.insert_parnames[idx]
                if name:
                    val = self.insert_parvals.get(idx, "")
                    lines.append(f"  /3/par{idx:<2} {name:<28} = {val}")
        if self.inst_plugin or self.inst_parnames:
            lines.append(f"Instrument: {self.inst_plugin or '?'} (page {self.inst_page or '?'})")
            for idx in sorted(self.inst_parnames):
                name = self.inst_parnames[idx]
                if name:
                    val = self.inst_parvals.get(idx, "")
                    lines.append(f"  /5/par{idx:<2} {name:<28} = {val}")
        return "\n".join(lines)


class OscEndpoint:
    """UDP socket + Bonjour advertisement + peer auto-learning."""

    def __init__(self, label: str, service_name: str, listen_port: int, logic_host: str, logic_port: int | None) -> None:
        self.label = label
        self.service_name = service_name
        self.listen_port = listen_port
        self.peer: tuple[str, int] | None = (logic_host, logic_port) if logic_port else None
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("0.0.0.0", listen_port))
        self.sock.setblocking(False)
        self.actual_port = self.sock.getsockname()[1]
        self.snap = LogicSnapshot()
        self.adv = BonjourAdvertiser(service_name, self.actual_port)
        self.lock = threading.Lock()

    def start(self) -> None:
        self.adv.start()
        print(f"[{self.label}] listening on UDP :{self.actual_port}, advertising '{self.service_name}' ({SERVICE_TYPE}.local)", flush=True)

    def close(self) -> None:
        self.adv.stop()
        self.sock.close()

    def send(self, address: str, *args: Any) -> bool:
        if self.peer is None:
            return False
        pkt = encode_osc(address, *args)
        self.sock.sendto(pkt, self.peer)
        return True

    def poll(self, verbose: bool = True) -> int:
        got = 0
        while True:
            try:
                data, addr = self.sock.recvfrom(65535)
            except BlockingIOError:
                break
            except OSError:
                break
            with self.lock:
                if self.peer is None:
                    self.peer = addr
                    print(f"[{self.label}] learned Logic peer {addr[0]}:{addr[1]}", flush=True)
                for osc_addr, osc_args in decode_osc(data):
                    cat = self.snap.update(osc_addr, osc_args)
                    got += 1
                    if verbose and (
                        cat != "other"
                        or any(k in osc_addr for k in ("par", "plug", "insert", "track", "page", "slot"))
                    ):
                        print(f"[{self.label}] <- {osc_addr} {osc_args}", flush=True)
        return got

    def pump_for(self, duration_s: float, verbose: bool = True) -> None:
        deadline = time.monotonic() + duration_s
        while time.monotonic() < deadline:
            self.poll(verbose=verbose)
            time.sleep(0.01)

    def send_pulse(self, address: str, wait_s: float = 0.08) -> None:
        if self.send(address, 1.0):
            print(f"[{self.label}] -> {address} 1.0")
            self.pump_for(wait_s)
            self.send(address, 0.0)
            print(f"[{self.label}] -> {address} 0.0")
        else:
            print(f"[{self.label}] no Logic peer known yet; waiting for incoming packet first", file=sys.stderr)

    def sweep(self, osc_path: str, duration_s: float = 3.0, hz: float = 30.0) -> None:
        if self.peer is None:
            print(f"[{self.label}] cannot sweep {osc_path}: no Logic peer known yet", file=sys.stderr)
            return
        steps = max(2, int(duration_s * hz))
        dt = 1.0 / hz
        print(f"[{self.label}] sweeping {osc_path} 0.0 -> 1.0 -> 0.0 over {duration_s:.1f}s ({hz:.0f} Hz) to {self.peer}")
        start = time.monotonic()
        for i in range(steps + 1):
            phase = i / steps
            # Smooth triangle 0 -> 1 -> 0 so Logic shows a clean bidirectional sweep.
            val = phase * 2.0 if phase <= 0.5 else 2.0 - phase * 2.0
            self.send(osc_path, float(val))
            self.poll(verbose=True)
            target = start + (i + 1) * dt
            sleep_s = target - time.monotonic()
            if sleep_s > 0:
                time.sleep(sleep_s)
        self.pump_for(0.25, verbose=True)


# --- Modes ------------------------------------------------------------------


def run_selftest() -> int:
    # 1. String padding edge cases (len 7 -> 1 NUL; len 8 -> 4 NULs).
    m7 = encode_osc("/3/par1", 0.5)
    assert m7.startswith(b"/3/par1\x00"), m7
    assert decode_osc(m7) == [("/3/par1", [0.5])], decode_osc(m7)

    m8 = encode_osc("/3/par10", 1, "Mix")
    assert m8.startswith(b"/3/par10\x00\x00\x00\x00"), m8
    dec8 = decode_osc(m8)
    assert dec8 == [("/3/par10", [1, "Mix"])], dec8

    m_empty = encode_osc("/3/page+")
    assert decode_osc(m_empty) == [("/3/page+", [])], decode_osc(m_empty)

    # 2. Bundle round-trip.
    bnd = encode_bundle([encode_osc("/3/par1", 0.25), encode_osc("/5/par2", "Cutoff")])
    dec_b = decode_osc(bnd)
    assert dec_b == [("/3/par1", [0.25]), ("/5/par2", ["Cutoff"])], dec_b

    # 3. Dual-socket UDP loopback test.
    a = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    b = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        a.bind(("127.0.0.1", 0))
        b.bind(("127.0.0.1", 0))
        a.settimeout(1.0)
        b.settimeout(1.0)
        port_b = b.getsockname()[1]
        a.sendto(encode_osc("/3/pluginname", "Timeless 3"), ("127.0.0.1", port_b))
        data, _ = b.recvfrom(4096)
        assert decode_osc(data) == [("/3/pluginname", ["Timeless 3"])]

        snap = LogicSnapshot()
        for addr, args in decode_osc(data):
            snap.update(addr, args)
        assert snap.insert_plugin == "Timeless 3"
    finally:
        a.close()
        b.close()

    # 4. dns-sd availability check (no lingering service registered).
    assert shutil.which("dns-sd") == DNS_SD or os.path.exists(DNS_SD), f"{DNS_SD} missing"
    print("selftest OK: OSC encode/decode, 4-byte padding, #bundle, UDP loopback, dns-sd present")
    return 0


def _wait_for_peer(eps: list[OscEndpoint], timeout_s: float) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        for ep in eps:
            ep.poll(verbose=True)
        if all(ep.peer is not None for ep in eps):
            return
        time.sleep(0.02)


def main() -> int:
    parser = argparse.ArgumentParser(description="Logic Pro TouchOSC.bundle OSC + Bonjour probe")
    parser.add_argument("--selftest", action="store_true", help="run offline OSC/UDP/dns-sd checks and exit")
    parser.add_argument("--name", default="LogicPad", help="Bonjour service name (default: LogicPad)")
    parser.add_argument("--port", type=int, default=9000, help="local UDP listen port (default: 9000)")
    parser.add_argument("--logic-host", default="127.0.0.1", help="Logic Pro host IP (default: 127.0.0.1)")
    parser.add_argument("--logic-port", type=int, default=None, help="Logic Pro UDP port if known (else learned from first packet)")
    parser.add_argument("--listen", action="store_true", help="advertise and print incoming OSC messages")
    parser.add_argument("--seconds", type=float, default=20.0, help="duration for --listen or peer wait (default: 20)")
    parser.add_argument("--discover", action="store_true", help="browse _osc._udp services on local.")
    parser.add_argument("--select-insert", type=int, choices=range(1, 13), metavar="1..12", help="send /3/mInsertEdit/<slot>/1 pulse")
    parser.add_argument("--page-next", action="store_true", help="send /3/page+ (or /5/page+ with --instrument)")
    parser.add_argument("--page-prev", action="store_true", help="send /3/page- (or /5/page- with --instrument)")
    parser.add_argument("--instrument", action="store_true", help="target instrument page (/5/...) for --page-next/--page-prev")
    parser.add_argument("--sweep", metavar="OSC_PATH", help="sweep OSC path 0..1..0 over 3s (e.g. /3/par1 or /5/par1)")
    parser.add_argument("--dual", action="store_true", help="run two endpoints (ports 9001 & 9002) to test multi-group Track Lock")
    parser.add_argument("--sweep-dual", nargs=2, metavar=("PATH1", "PATH2"), help="in --dual mode, sweep PATH1 and PATH2 simultaneously")
    parser.add_argument("--name1", default="LogicPad 1", help="first Bonjour name in --dual mode")
    parser.add_argument("--name2", default="LogicPad 2", help="second Bonjour name in --dual mode")
    parser.add_argument("--port1", type=int, default=9001, help="first UDP port in --dual mode")
    parser.add_argument("--port2", type=int, default=9002, help="second UDP port in --dual mode")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()

    if args.discover:
        svcs = discover_osc_services(timeout_s=2.5)
        if not svcs:
            print("No _osc._udp services found.")
        for name, port in svcs:
            print(f"{name} -> port {port}")
        return 0

    if args.dual:
        ep1 = OscEndpoint("OSC-1", args.name1, args.port1, args.logic_host, args.logic_port)
        ep2 = OscEndpoint("OSC-2", args.name2, args.port2, args.logic_host, args.logic_port)
        try:
            ep1.start()
            ep2.start()
            print("In Logic Pro: add both TouchOSC devices in Control Surfaces > Setup into separate groups, set Track Lock on each.")
            _wait_for_peer([ep1, ep2], timeout_s=args.seconds)
            if args.sweep_dual:
                p1, p2 = args.sweep_dual
                t1 = threading.Thread(target=ep1.sweep, args=(p1, 3.0, 30.0))
                t2 = threading.Thread(target=ep2.sweep, args=(p2, 3.0, 30.0))
                t1.start()
                t2.start()
                t1.join()
                t2.join()
            else:
                # Stay alive for the remainder of the listening window.
                ep1.pump_for(1.0)
                ep2.pump_for(1.0)
            print()
            print(ep1.snap.summary("OSC-1"))
            print()
            print(ep2.snap.summary("OSC-2"))
            return 0
        except KeyboardInterrupt:
            print("\nStopping...")
            print(ep1.snap.summary("OSC-1"))
            print(ep2.snap.summary("OSC-2"))
            return 0
        finally:
            ep1.close()
            ep2.close()

    ep = OscEndpoint("OSC", args.name, args.port, args.logic_host, args.logic_port)
    deadline = time.monotonic() + args.seconds
    try:
        ep.start()
        if ep.peer is None:
            print(f"Waiting up to {args.seconds:.0f}s for Logic Pro packets (confirm 'Add' if Logic prompts)...", flush=True)
            _wait_for_peer([ep], timeout_s=max(0.0, deadline - time.monotonic()))

        did_action = False
        if args.select_insert is not None:
            did_action = True
            ep.send_pulse(f"/3/mInsertEdit/{args.select_insert}/1")
            ep.pump_for(1.0)
        if args.page_next:
            did_action = True
            ep.send_pulse("/5/page+" if args.instrument else "/3/page+")
            ep.pump_for(0.6)
        if args.page_prev:
            did_action = True
            ep.send_pulse("/5/page-" if args.instrument else "/3/page-")
            ep.pump_for(0.6)
        if args.sweep:
            did_action = True
            ep.sweep(args.sweep, duration_s=3.0, hz=30.0)

        if args.listen or not did_action:
            remaining = max(0.0, deadline - time.monotonic()) if not did_action else 0.5
            if args.listen and not did_action:
                ep.pump_for(remaining)
            elif args.listen:
                ep.pump_for(0.5)
            else:
                ep.pump_for(remaining)

        print(flush=True)
        print(ep.snap.summary("OSC"), flush=True)
        return 0
    except KeyboardInterrupt:
        print("\nStopping...")
        print(ep.snap.summary("OSC"))
        return 0
    finally:
        ep.close()


if __name__ == "__main__":
    raise SystemExit(main())
