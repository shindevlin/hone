"""HyFix reader: records every RTCM3 frame the HyFix GNSS base station sends.

The HyFix MCMv3 streams RTCM3 corrections to GEODNET through grouchly. Ferryman
serves a read-only copy of that stream over TCP (default 100.90.146.17:2948). This
reader splits it into frames and records each one whole (base64), plus what can be
read from it: message type, station id, CRC check, the constellation and satellite
and signal counts of MSM observation messages, and the antenna position of 1005/1006.
A frame that fails its CRC is recorded too, flagged, and so is a dead stream.
"""

from __future__ import annotations

import base64
import logging
import socket
import threading
from typing import Any, Dict, Iterator, Optional, Tuple

log = logging.getLogger("hone-meshtastic.hyfix")

REGISTER_TYPE = "gps"
KIND = "gnss"

MSM_GNSS = {107: "GPS", 108: "GLONASS", 109: "Galileo", 110: "SBAS", 111: "QZSS",
            112: "BeiDou", 113: "NavIC"}


def add_args(group) -> None:
    group.add_argument("--hyfix-host", default="100.90.146.17", help="RTCM3 tee host")
    group.add_argument("--hyfix-port", type=int, default=2948, help="RTCM3 tee port")
    group.add_argument("--hyfix-sensor", default="grouchly-hyfix",
                       help="sensor name (id becomes <owner>/<name>)")
    group.add_argument("--hyfix-idle", type=float, default=60.0,
                       help="seconds without a byte before the stream counts as down")


# ── RTCM3 ────────────────────────────────────────────────────────────────

def _crc24q_table():
    t = []
    for i in range(256):
        c = i << 16
        for _ in range(8):
            c <<= 1
            if c & 0x1000000:
                c ^= 0x1864CFB
        t.append(c & 0xFFFFFF)
    return t


_CRC = _crc24q_table()


def crc24q(data: bytes) -> int:
    c = 0
    for b in data:
        c = ((c << 8) & 0xFFFFFF) ^ _CRC[((c >> 16) ^ b) & 0xFF]
    return c


class Bits:
    def __init__(self, data: bytes):
        self.v = int.from_bytes(data, "big")
        self.n = len(data) * 8
        self.pos = 0

    def u(self, k: int) -> int:
        if self.pos + k > self.n:
            raise ValueError("frame too short")
        out = (self.v >> (self.n - self.pos - k)) & ((1 << k) - 1)
        self.pos += k
        return out

    def s(self, k: int) -> int:
        x = self.u(k)
        return x - (1 << k) if x & (1 << (k - 1)) else x

    def skip(self, k: int) -> None:
        self.u(k) if k else None


def split_frames(buf: bytearray) -> Iterator[Tuple[bytes, bool]]:
    """Pull complete RTCM3 frames out of buf (in place). Yields (frame, crc_ok).
    Bytes before a preamble are dropped; a frame with a bad CRC is still yielded."""
    while True:
        i = buf.find(b"\xd3")
        if i < 0:
            buf.clear()
            return
        if i:
            del buf[:i]
        if len(buf) < 3:
            return
        length = ((buf[1] & 0x03) << 8) | buf[2]
        if buf[1] & 0xFC:  # reserved bits must be 0: not a real preamble
            del buf[:1]
            continue
        total = 3 + length + 3
        if len(buf) < total:
            return
        frame = bytes(buf[:total])
        ok = crc24q(frame[:-3]) == int.from_bytes(frame[-3:], "big")
        if not ok:
            # A corrupted real frame is followed by another preamble: report it whole.
            # Otherwise this 0xD3 was just a data byte: resync one byte on.
            if len(buf) > total and buf[total] == 0xD3:
                del buf[:total]
                yield frame, False
            else:
                del buf[:1]
            continue
        del buf[:total]
        yield frame, True


def describe(frame: bytes, crc_ok: bool) -> Dict[str, Any]:
    payload = frame[3:-3]
    r: Dict[str, Any] = {"k": "rtcm", "len": len(payload), "crc_ok": crc_ok,
                         "raw": base64.b64encode(frame).decode()}
    if not crc_ok or len(payload) < 3:
        return r
    try:
        b = Bits(payload)
        mt = b.u(12)
        r["type"] = mt
        r["station"] = b.u(12)
        if mt in (1005, 1006):
            r["itrf_year"] = b.u(6)
            r["gps"], r["glo"], r["gal"], r["ref"] = b.u(1), b.u(1), b.u(1), b.u(1)
            x = b.s(38)
            b.skip(2)
            y = b.s(38)
            b.skip(2)
            z = b.s(38)
            r["ecef_m"] = [round(x * 1e-4, 4), round(y * 1e-4, 4), round(z * 1e-4, 4)]
            if mt == 1006:
                r["ant_height_m"] = round(b.u(16) * 1e-4, 4)
        elif 1071 <= mt <= 1137 and mt // 10 in MSM_GNSS:
            r["gnss"] = MSM_GNSS[mt // 10]
            r["msm"] = mt % 10
            r["epoch"] = b.u(30)
            r["multi"] = b.u(1)
            b.skip(3 + 7 + 2 + 2 + 1 + 3)
            sats = b.u(64)
            sigs = b.u(32)
            r["sats"] = bin(sats).count("1")
            r["sigs"] = bin(sigs).count("1")
            r["sat_ids"] = [i + 1 for i in range(64) if sats >> (63 - i) & 1]
    except ValueError as e:
        r["parse_error"] = str(e)
    return r


def value_of(r: Dict[str, Any]) -> Optional[float]:
    """Representative number: satellites in an MSM frame."""
    return float(r["sats"]) if "sats" in r else None


# ── main loop ────────────────────────────────────────────────────────────

def run(core: Any, stop: threading.Event, args: Any) -> None:
    sid = core.sensor_id(args.hyfix_sensor) if "/" not in args.hyfix_sensor else args.hyfix_sensor
    core.declare(sid, KIND, REGISTER_TYPE, always=True)
    backoff = 1.0
    while not stop.is_set():
        try:
            log.info("hyfix: connecting to %s:%s as %s", args.hyfix_host, args.hyfix_port, sid)
            with socket.create_connection((args.hyfix_host, args.hyfix_port), timeout=5) as s:
                s.settimeout(1.0)
                buf = bytearray()
                idle = 0.0
                while not stop.is_set():
                    try:
                        chunk = s.recv(65536)
                    except socket.timeout:
                        idle += 1.0
                        if idle >= args.hyfix_idle:
                            raise ConnectionError(f"no data for {idle:.0f}s")
                        continue
                    if not chunk:
                        raise ConnectionError("tee closed the connection")
                    idle = 0.0
                    backoff = 1.0
                    buf += chunk
                    for frame, ok in split_frames(buf):
                        r = describe(frame, ok)
                        core.record(sid, r, value=value_of(r))
                    if len(buf) > 1 << 16:  # garbage with no preamble for too long
                        core.record(sid, {"k": "junk", "bytes": len(buf)}, value=None)
                        buf.clear()
        except (OSError, ConnectionError) as e:
            log.warning("hyfix: %s; retrying in %.0fs", e, backoff)
            core.record(sid, {"k": "down", "error": str(e)[:200]}, value=None)
            stop.wait(backoff)
            backoff = min(backoff * 2, 60.0)
