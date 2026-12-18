"""SDR reader: records what the RTL-SDR sees, without shipping raw samples.

Each cycle (default every 600 s) has two parts on the shared rtl_tcp endpoint,
which takes one client at a time:

1. **Power scan.** Step the tuner across its range (default 24-1700 MHz, 2 MHz
   steps at 2.4 MS/s). At each step take an FFT and keep the median (noise floor)
   and peak level in dBFS and the peak's frequency. One reading per scan holds every
   step, and every bin more than --sdr-hit-db above its step's floor becomes a "hit".
   A quiet scan is still recorded in full.
2. **Decoders.** If rtl_433 is installed, run it against rtl_tcp for the rest of the
   cycle (hopping 433.92 / 915 MHz by default) and record every decoded message with
   time, frequency and level.

Format: see SCAN_FORMAT below; it is noted in _project/decisions.md.
"""

from __future__ import annotations

import json
import logging
import shutil
import socket
import struct
import subprocess
import threading
import time
from typing import Any, Dict, List, Optional, Tuple

log = logging.getLogger("hone-meshtastic.sdr")

REGISTER_TYPE = "sdr"
KIND = "sdr"
SCAN_FORMAT = 1  # reading {"k":"scan","fmt":1,"start_hz","step_hz","rate","fft","gain",
                 #          "floor_db":[..],"peak_db":[..],"peak_off_hz":[..],"hits":[[hz,db,above_db],..]}

# rtl_tcp commands
CMD_FREQ, CMD_RATE, CMD_GAIN_MODE, CMD_GAIN, CMD_AGC = 0x01, 0x02, 0x03, 0x04, 0x08

TUNERS = {1: "E4000", 2: "FC0012", 3: "FC0013", 4: "FC2580", 5: "R820T", 6: "R828D"}


def add_args(group) -> None:
    group.add_argument("--sdr-host", default="100.90.146.17", help="rtl_tcp host")
    group.add_argument("--sdr-port", type=int, default=1234, help="rtl_tcp port")
    group.add_argument("--sdr-sensor", default="grouchly-sdr",
                       help="sensor name (id becomes <owner>/<name>)")
    group.add_argument("--sdr-source", action="append", default=None, metavar="NAME=HOST:PORT",
                       help="an rtl_tcp to record, repeat for more dongles; replaces "
                            "--sdr-sensor/--sdr-host/--sdr-port when given")
    group.add_argument("--sdr-cycle", type=float, default=600.0,
                       help="seconds per cycle (one full scan, then rtl_433 for the rest)")
    group.add_argument("--sdr-start-mhz", type=float, default=24.0)
    group.add_argument("--sdr-stop-mhz", type=float, default=1700.0)
    group.add_argument("--sdr-rate", type=int, default=2_400_000, help="samples/s")
    group.add_argument("--sdr-gain", type=float, default=None,
                       help="tuner gain in dB (default: automatic)")
    group.add_argument("--sdr-fft", type=int, default=1024, help="FFT size")
    group.add_argument("--sdr-avg", type=int, default=16, help="FFTs averaged per step")
    group.add_argument("--sdr-hit-db", type=float, default=12.0,
                       help="a bin this far above the step's floor is recorded as a hit")
    group.add_argument("--sdr-decode-freqs", default="433.92M,915M",
                       help="rtl_433 frequencies (comma list; empty turns decoding off)")
    group.add_argument("--sdr-rtl433", default="rtl_433", help="rtl_433 binary")


def sensor_id(core: Any, args: Any) -> str:
    name = getattr(args, "sdr_sensor", None) or "grouchly-sdr"
    return name if "/" in name else core.sensor_id(name)


def sources(core: Any, args: Any) -> List[Tuple[str, str, int]]:
    """(sensor id, host, port) for every rtl_tcp to record."""
    specs = getattr(args, "sdr_source", None)
    if not specs:
        return [(sensor_id(core, args), args.sdr_host, int(args.sdr_port))]
    out = []
    for spec in specs:
        name, _, addr = spec.partition("=")
        host, _, port = addr.rpartition(":")
        if not name or not host or not port.isdigit():
            raise ValueError(f"--sdr-source wants NAME=HOST:PORT, got {spec!r}")
        out.append((name if "/" in name else core.sensor_id(name), host, int(port)))
    return out


# ── rtl_tcp client ───────────────────────────────────────────────────────

class RtlTcp:
    def __init__(self, host: str, port: int, timeout: float = 5.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        hdr = self._exact(12)
        magic, tuner, ngains = struct.unpack(">4sII", hdr)
        if magic != b"RTL0":
            if magic.startswith(b"busy") or b"busy" in hdr:
                raise ConnectionError("rtl_tcp busy (another client holds it)")
            raise ConnectionError(f"not an rtl_tcp server (header {hdr!r})")
        self.tuner = TUNERS.get(tuner, str(tuner))
        self.ngains = ngains

    def _exact(self, n: int) -> bytes:
        out = bytearray()
        while len(out) < n:
            chunk = self.sock.recv(n - len(out))
            if not chunk:
                raise ConnectionError("rtl_tcp closed the connection")
            out += chunk
        return bytes(out)

    def cmd(self, c: int, v: int) -> None:
        self.sock.sendall(struct.pack(">BI", c, v & 0xFFFFFFFF))

    def drain(self, max_bytes: int) -> None:
        """Throw away samples already queued from before the last retune, up to
        max_bytes (the stream never pauses, so draining 'everything' never ends)."""
        self.sock.settimeout(0.01)
        left = max_bytes
        try:
            while left > 0:
                chunk = self.sock.recv(min(left, 1 << 18))
                if not chunk:
                    raise ConnectionError("rtl_tcp closed the connection")
                left -= len(chunk)
        except (socket.timeout, BlockingIOError):
            pass
        finally:
            self.sock.settimeout(5.0)

    def read(self, nbytes: int) -> bytes:
        return self._exact(nbytes)

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


# ── scan maths ───────────────────────────────────────────────────────────

def step_power(raw: bytes, fft: int, avg: int):
    """Average power spectrum (dBFS, DC-centred) of interleaved unsigned 8-bit IQ."""
    import numpy as np
    a = np.frombuffer(raw, dtype=np.uint8).astype(np.float32)
    a = (a - 127.5) / 127.5
    iq = a[0::2] + 1j * a[1::2]
    n = min(avg, len(iq) // fft)
    if n < 1:
        raise ValueError("not enough samples for one FFT")
    blocks = iq[: n * fft].reshape(n, fft) * np.hanning(fft)
    p = (np.abs(np.fft.fftshift(np.fft.fft(blocks, axis=1), axes=1)) ** 2).mean(axis=0)
    p = p / (fft * fft)
    db = 10 * np.log10(p + 1e-20)
    return db


def summarise_step(db, center_hz: int, rate: int, hit_db: float,
                   keep_frac: float = 0.8) -> Tuple[float, float, int, List[List[float]]]:
    """Floor, peak and hits for one step. Only the middle keep_frac of the band is used
    (the edges roll off, and the DC spike at the centre is masked)."""
    import numpy as np
    fft = len(db)
    lo = int(fft * (1 - keep_frac) / 2)
    hi = fft - lo
    use = db[lo:hi].copy()
    mid = fft // 2 - lo
    use[max(mid - 2, 0): mid + 3] = np.median(use)  # mask the DC spike
    floor = float(np.median(use))
    i = int(np.argmax(use))
    peak = float(use[i])
    bin_hz = rate / fft
    peak_off = int(round((i + lo - fft // 2) * bin_hz))
    hits = []
    above = np.nonzero(use > floor + hit_db)[0]
    for j in above:
        # keep only local maxima so one strong carrier isn't many hits
        if (j > 0 and use[j - 1] > use[j]) or (j + 1 < len(use) and use[j + 1] > use[j]):
            continue
        hz = int(round(center_hz + (j + lo - fft // 2) * bin_hz))
        hits.append([hz, round(float(use[j]), 1), round(float(use[j]) - floor, 1)])
    return round(floor, 1), round(peak, 1), peak_off, hits


def plan_steps(start_hz: int, stop_hz: int, step_hz: int) -> List[int]:
    first = start_hz + step_hz // 2
    out = []
    c = first
    while c - step_hz // 2 < stop_hz:
        out.append(c)
        c += step_hz
    return out


def scan(rtl: RtlTcp, args: Any, stop: threading.Event) -> Optional[Dict[str, Any]]:
    rate = int(args.sdr_rate)
    step_hz = int(rate * 0.8) // 100_000 * 100_000  # use the flat 80% of each step
    centres = plan_steps(int(args.sdr_start_mhz * 1e6), int(args.sdr_stop_mhz * 1e6), step_hz)
    fft, avg = int(args.sdr_fft), int(args.sdr_avg)
    rtl.cmd(CMD_RATE, rate)
    if args.sdr_gain is None:
        rtl.cmd(CMD_GAIN_MODE, 0)
        gain = "auto"
    else:
        rtl.cmd(CMD_GAIN_MODE, 1)
        rtl.cmd(CMD_GAIN, int(round(args.sdr_gain * 10)))
        gain = args.sdr_gain
    t0 = time.time()
    floors, peaks, offs, hits = [], [], [], []
    nbytes = fft * avg * 2
    settle = rate * 2 // 50  # 20 ms of samples thrown away after each retune
    for c in centres:
        if stop.is_set():
            return None
        rtl.cmd(CMD_FREQ, c)
        rtl.drain(rate * 2 // 8)        # up to 125 ms of stale samples
        rtl.read(settle - settle % 2)
        db = step_power(rtl.read(nbytes), fft, avg)
        f, p, o, h = summarise_step(db, c, rate, float(args.sdr_hit_db))
        floors.append(f), peaks.append(p), offs.append(o), hits.extend(h)
    return {"k": "scan", "fmt": SCAN_FORMAT, "t": int(t0), "secs": round(time.time() - t0, 1),
            "tuner": rtl.tuner, "start_hz": centres[0], "step_hz": step_hz, "rate": rate,
            "fft": fft, "avg": avg, "gain": gain, "floor_db": floors, "peak_db": peaks,
            "peak_off_hz": offs, "hits": hits}


def scan_value(r: Dict[str, Any]) -> Optional[float]:
    """Representative number: the scan's median noise floor (dBFS)."""
    fl = sorted(r.get("floor_db") or [])
    return fl[len(fl) // 2] if fl else None


# ── rtl_433 ──────────────────────────────────────────────────────────────

def decode_reading(line: str) -> Optional[Dict[str, Any]]:
    try:
        msg = json.loads(line)
    except ValueError:
        return None
    if not isinstance(msg, dict) or "model" not in msg:
        return None
    r = {"k": "decode", "via": "rtl_433", "msg": msg}
    t = msg.get("time")
    if isinstance(t, (int, float)):
        r["t"] = int(t)
    elif isinstance(t, str) and t.replace(".", "", 1).isdigit():
        r["t"] = int(float(t))
    return r


def run_rtl433(core: Any, sid: str, args: Any, seconds: float, stop: threading.Event,
               host: Optional[str] = None, port: Optional[int] = None) -> int:
    freqs = [f for f in (args.sdr_decode_freqs or "").split(",") if f.strip()]
    exe = shutil.which(args.sdr_rtl433)
    if not freqs or not exe or seconds < 10:
        return 0
    host, port = host or args.sdr_host, port or args.sdr_port
    cmd = [exe, "-d", f"rtl_tcp:{host}:{port}", "-F", "json",
           "-M", "time:unix", "-M", "level", "-M", "protocol", "-T", str(int(seconds))]
    for f in freqs:
        cmd += ["-f", f.strip()]
    if len(freqs) > 1:
        cmd += ["-H", str(max(10, int(seconds // (2 * len(freqs)))))]
    n = 0
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    try:
        for line in proc.stdout:
            r = decode_reading(line)
            if r is not None:
                core.record(sid, r, value=None)
                n += 1
            if stop.is_set():
                break
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                proc.kill()
    return n


# ── main loop ────────────────────────────────────────────────────────────

def run(core: Any, stop: threading.Event, args: Any) -> None:
    """One thread per dongle; returns when stop is set and they have finished."""
    srcs = sources(core, args)
    for sid, _, _ in srcs:
        core.declare(sid, KIND, REGISTER_TYPE, always=True)
    if not shutil.which(args.sdr_rtl433):
        log.info("sdr: %s not installed; recording power scans only", args.sdr_rtl433)
    threads = [threading.Thread(target=_follow, args=(core, stop, args, sid, h, p),
                                name=f"sdr:{sid}", daemon=True) for sid, h, p in srcs]
    for t in threads:
        t.start()
    for t in threads:
        t.join()


def _follow(core: Any, stop: threading.Event, args: Any, sid: str, host: str, port: int) -> None:
    backoff = 5.0
    while not stop.is_set():
        start = time.time()
        try:
            rtl = RtlTcp(host, port)
            try:
                r = scan(rtl, args, stop)
            finally:
                rtl.close()
            if r is None:
                break
            core.record(sid, r, value=scan_value(r))
            log.info("sdr %s: scan %d steps in %.0fs, floor %s dBFS, %d hits",
                     sid, len(r["floor_db"]), r["secs"], scan_value(r), len(r["hits"]))
            backoff = 5.0
            left = args.sdr_cycle - (time.time() - start) - 5
            if left > 0:
                time.sleep(1.0)  # let rtl_tcp notice the scan client left
                run_rtl433(core, sid, args, left, stop, host, port)
        except (OSError, ConnectionError, ValueError) as e:
            log.warning("sdr %s: %s; retrying in %.0fs", sid, e, backoff)
            core.record(sid, {"k": "down", "error": str(e)[:200]}, value=None)
            stop.wait(backoff)
            backoff = min(backoff * 2, 300.0)
            continue
        stop.wait(max(0.0, args.sdr_cycle - (time.time() - start)))
