import json
import socket
import struct
import threading
import time
from types import SimpleNamespace

import numpy as np
import pytest

from hone_meshtastic.readers import gps, hyfix, sdr


class FakeCore:
    def sensor_id(self, name):
        return f"josh/{name}"

    def __init__(self):
        self.declared = []
        self.records = []
        self.lock = threading.Lock()

    def declare(self, sensor_id, kind, register_type, always=True):
        self.declared.append((sensor_id, kind, register_type, always))

    def record(self, sensor_id, reading, value=None):
        with self.lock:
            self.records.append((sensor_id, reading, value))


def _server(handler):
    srv = socket.socket()
    srv.bind(("127.0.0.1", 0))
    srv.listen(1)

    def loop():
        conn, _ = srv.accept()
        try:
            handler(conn)
        finally:
            conn.close()
            srv.close()

    threading.Thread(target=loop, daemon=True).start()
    return srv.getsockname()[1]


# ── gps ──────────────────────────────────────────────────────────────────

def test_gps_records_every_report_including_no_fix():
    reports = [
        {"class": "VERSION", "release": "3.22"},
        {"class": "TPV", "device": "/dev/ttyACM0", "mode": 1, "time": "2026-12-03T15:30:00Z"},
        {"class": "SKY", "satellites": [{"PRN": 5, "ss": 18, "used": False},
                                        {"PRN": 9, "ss": 12, "used": False}]},
        {"class": "TPV", "mode": 3, "lat": 13.7, "lon": -89.2, "alt": 650.0},
    ]

    def handler(conn):
        assert conn.recv(100).startswith(b"?WATCH=")
        for r in reports:
            conn.sendall(json.dumps(r).encode() + b"\n")
        time.sleep(0.5)

    port = _server(handler)
    core, stop = FakeCore(), threading.Event()
    args = SimpleNamespace(gps_source=[f"grouchly-gps=127.0.0.1:{port}"])
    t = threading.Thread(target=gps.run, args=(core, stop, args), daemon=True)
    t.start()
    deadline = time.time() + 5
    while len([r for r in core.records if r[1]["k"] != "down"]) < 4 and time.time() < deadline:
        time.sleep(0.05)
    stop.set()
    t.join(5)

    assert core.declared == [("josh/grouchly-gps", "gps", "gps", True)]
    got = [r for r in core.records if r[1]["k"] != "down"]
    assert [r[1]["k"] for r in got] == ["version", "tpv", "sky", "tpv"]
    assert got[1][1]["mode"] == 1 and got[1][2] == 1.0          # no fix is recorded
    assert got[2][1]["seen"] == 2 and got[2][1]["used"] == 0 and got[2][2] == 0.0
    assert got[2][1]["satellites"][0]["PRN"] == 5               # nothing trimmed
    assert got[3][1]["lat"] == 13.7 and got[3][2] == 3.0


def test_gps_records_when_gpsd_is_down():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()  # nothing listens here
    core, stop = FakeCore(), threading.Event()
    args = SimpleNamespace(gps_source=[f"josh/x-gps=127.0.0.1:{port}"])
    t = threading.Thread(target=gps.run, args=(core, stop, args), daemon=True)
    t.start()
    time.sleep(0.3)
    stop.set()
    t.join(5)
    assert core.records and core.records[0][0] == "josh/x-gps"
    assert core.records[0][1]["k"] == "down"


# ── sdr maths ────────────────────────────────────────────────────────────

def _iq_bytes(n, tone_bin=None, fft=1024, amp=0.5, noise=0.01, seed=1):
    rng = np.random.default_rng(seed)
    i = rng.normal(0, noise, n)
    q = rng.normal(0, noise, n)
    if tone_bin is not None:
        k = np.arange(n)
        ph = 2 * np.pi * tone_bin * k / fft
        i = i + amp * np.cos(ph)
        q = q + amp * np.sin(ph)
    a = np.empty(2 * n)
    a[0::2], a[1::2] = i, q
    return np.clip(np.round(a * 127.5 + 127.5), 0, 255).astype(np.uint8).tobytes()


def test_scan_step_finds_tone_and_quiet_step_has_no_hits():
    rate, fft = 2_400_000, 1024
    quiet = sdr.step_power(_iq_bytes(fft * 16), fft, 16)
    f, p, off, hits = sdr.summarise_step(quiet, 100_000_000, rate, 12.0)
    assert hits == []
    tone = sdr.step_power(_iq_bytes(fft * 16, tone_bin=200), fft, 16)
    f2, p2, off2, hits2 = sdr.summarise_step(tone, 100_000_000, rate, 12.0)
    assert p2 - f2 > 30
    assert abs(off2 - 200 * rate / fft) < rate / fft * 1.5
    assert len(hits2) >= 1 and abs(hits2[0][0] - (100_000_000 + 200 * rate / fft)) < 5000


def test_plan_steps_covers_range():
    c = sdr.plan_steps(24_000_000, 1_700_000_000, 1_900_000)
    assert c[0] - 950_000 == 24_000_000
    assert c[-1] + 950_000 >= 1_700_000_000
    assert all(b - a == 1_900_000 for a, b in zip(c, c[1:]))


# ── sdr against a fake rtl_tcp ───────────────────────────────────────────

def test_sdr_cycle_records_a_full_scan():
    stop_srv = threading.Event()
    cmds = []

    def handler(conn):
        conn.sendall(struct.pack(">4sII", b"RTL0", 5, 29))
        noise = _iq_bytes(1 << 16)

        def reader():
            buf = b""
            while not stop_srv.is_set():
                try:
                    d = conn.recv(64)
                except OSError:
                    return
                if not d:
                    return
                buf += d
                while len(buf) >= 5:
                    cmds.append(struct.unpack(">BI", buf[:5]))
                    buf = buf[5:]

        threading.Thread(target=reader, daemon=True).start()
        while not stop_srv.is_set():
            try:
                conn.sendall(noise)
            except OSError:
                return

    port = _server(handler)
    core, stop = FakeCore(), threading.Event()
    args = SimpleNamespace(
        sdr_host="127.0.0.1", sdr_port=port, sdr_sensor=None, sdr_cycle=1.0,
        sdr_start_mhz=100.0, sdr_stop_mhz=110.0, sdr_rate=2_400_000, sdr_gain=None,
        sdr_fft=1024, sdr_avg=4, sdr_hit_db=12.0, sdr_decode_freqs="",
        sdr_rtl433="definitely-not-installed")
    t = threading.Thread(target=sdr.run, args=(core, stop, args), daemon=True)
    t.start()
    deadline = time.time() + 20
    while not any(r[1]["k"] == "scan" for r in core.records) and time.time() < deadline:
        time.sleep(0.1)
    stop.set()
    stop_srv.set()
    t.join(10)

    assert core.declared == [("josh/grouchly-sdr", "sdr", "sdr", True)]
    scans = [r for r in core.records if r[1]["k"] == "scan"]
    assert scans, core.records
    s = scans[0][1]
    assert s["fmt"] == 1 and s["tuner"] == "R820T"
    assert len(s["floor_db"]) == len(s["peak_db"]) == len(s["peak_off_hz"]) >= 5
    assert scans[0][2] is not None  # the median floor is the value
    assert any(c == sdr.CMD_FREQ for c, _ in cmds)


def test_rtl433_line_becomes_decode_reading():
    r = sdr.decode_reading('{"time":"1764775800","model":"Acurite-Tower","id":1234,'
                           '"temperature_C":24.1,"freq":433.92,"rssi":-8.1}')
    assert r["k"] == "decode" and r["t"] == 1764775800 and r["msg"]["model"] == "Acurite-Tower"
    assert sdr.decode_reading("not json") is None


def test_gps_sources_default_and_many():
    core = FakeCore()
    assert gps.sources(core, SimpleNamespace(gps_source=None)) == [
        ("josh/grouchly-gps", "100.90.146.17", 2947)]
    got = gps.sources(core, SimpleNamespace(gps_source=[
        "grouchly-gps=100.90.146.17:2947", "grouchly-hyfix=100.90.146.17:2948"]))
    assert [g[0] for g in got] == ["josh/grouchly-gps", "josh/grouchly-hyfix"]
    with pytest.raises(ValueError):
        gps.sources(core, SimpleNamespace(gps_source=["nope"]))


# ── hyfix (RTCM3) ────────────────────────────────────────────────────────

class _BitWriter:
    def __init__(self):
        self.v, self.n = 0, 0

    def put(self, x, k):
        self.v = (self.v << k) | (x & ((1 << k) - 1))
        self.n += k

    def bytes(self):
        pad = (-self.n) % 8
        return (self.v << pad).to_bytes((self.n + pad) // 8, "big")


def _frame(payload: bytes) -> bytes:
    head = bytes([0xD3, (len(payload) >> 8) & 3, len(payload) & 0xFF]) + payload
    return head + hyfix.crc24q(head).to_bytes(3, "big")


def _msm(mt=1077, station=7, sats=(3, 8, 17)):
    w = _BitWriter()
    w.put(mt, 12); w.put(station, 12); w.put(123456, 30); w.put(0, 1)
    w.put(0, 3 + 7 + 2 + 2 + 1 + 3)
    mask = 0
    for s in sats:
        mask |= 1 << (64 - s)
    w.put(mask, 64); w.put(0b11 << 30, 32)
    return _frame(w.bytes())


def _arp(x=-1_234_567.8901, y=-6_000_000.1234, z=1_500_000.5):
    w = _BitWriter()
    w.put(1005, 12); w.put(7, 12); w.put(0, 6); w.put(1, 1); w.put(1, 1); w.put(1, 1); w.put(0, 1)
    w.put(round(x * 1e4), 38); w.put(0, 2); w.put(round(y * 1e4), 38); w.put(0, 2)
    w.put(round(z * 1e4), 38)
    return _frame(w.bytes())


def test_crc24q_known_vector():
    # RTCM3 1005 frame from the RTCM spec example (D3 00 13 3E D7 D3 02 02 98 0E DE EF 34 B4 BD 62 AC 09 41 98 6F 33 36 0B 98)
    f = bytes.fromhex("D300133ED7D30202980EDEEF34B4BD62AC0941986F33360B98")
    assert hyfix.crc24q(f[:-3]) == int.from_bytes(f[-3:], "big")
    r = hyfix.describe(f, True)
    assert r["type"] == 1005 and r["station"] == 2003
    assert r["ecef_m"] == [1114104.5999, -4850729.7108, 3975521.4643]


def test_split_frames_handles_noise_partial_and_bad_crc():
    good1, good2 = _msm(), _arp()
    bad = bytearray(_msm(sats=(1,)))
    bad[6] ^= 0xFF
    buf = bytearray(b"\x00\x11junk" + good1 + bytes(bad) + good2[:10])
    got = list(hyfix.split_frames(buf))
    assert [ok for _, ok in got] == [True, False]
    assert got[0][0] == good1
    buf += good2[10:]
    got2 = list(hyfix.split_frames(buf))
    assert got2 == [(good2, True)] and len(buf) == 0


def test_describe_msm_and_arp():
    r = hyfix.describe(_msm(1077, 7, (3, 8, 17)), True)
    assert r["gnss"] == "GPS" and r["msm"] == 7 and r["sats"] == 3 and r["sat_ids"] == [3, 8, 17]
    assert r["sigs"] == 2 and hyfix.value_of(r) == 3.0 and r["raw"]
    a = hyfix.describe(_arp(), True)
    assert a["type"] == 1005 and a["ecef_m"] == [-1234567.8901, -6000000.1234, 1500000.5]
    assert hyfix.describe(_msm(1127), True)["gnss"] == "BeiDou"


def test_hyfix_run_records_every_frame():
    frames = _arp() + _msm() + _msm(1087, sats=(2, 4))

    def handler(conn):
        conn.sendall(b"noise" + frames)
        time.sleep(0.5)

    port = _server(handler)
    core, stop = FakeCore(), threading.Event()
    args = SimpleNamespace(hyfix_host="127.0.0.1", hyfix_port=port,
                           hyfix_sensor="grouchly-hyfix", hyfix_idle=60.0)
    t = threading.Thread(target=hyfix.run, args=(core, stop, args), daemon=True)
    t.start()
    deadline = time.time() + 5
    while len([r for r in core.records if r[1]["k"] == "rtcm"]) < 3 and time.time() < deadline:
        time.sleep(0.05)
    stop.set()
    t.join(5)
    assert core.declared == [("josh/grouchly-hyfix", "gnss", "gps", True)]
    rt = [r[1] for r in core.records if r[1]["k"] == "rtcm"]
    assert [r["type"] for r in rt] == [1005, 1077, 1087]
    assert rt[2]["gnss"] == "GLONASS"
