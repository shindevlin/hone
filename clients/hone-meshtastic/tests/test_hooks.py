"""Hooks: sources list (opt-in, off sticks), runner (on/off within seconds), adapters
(gpsd, rtl_tcp, ADS-B, Home Assistant, Reticulum), contents guardrail, join."""

import json
import socket
import sys
import threading
import time
import types
from pathlib import Path
from types import SimpleNamespace

import pytest

from hone_meshtastic import cli, join
from hone_meshtastic import hooks as hooks_pkg
from hone_meshtastic.core import Core, CoreConfig, Registry
from hone_meshtastic.hooks import base, builtin, reticulum
from hone_meshtastic.hooks.base import Adapter, Found
from hone_meshtastic.hooks.runner import Runner
from hone_meshtastic.hooks.sources import SourceList
from hone_meshtastic.readers import mesh
from hone_meshtastic.signer import Signer

from test_join import BRIDGE_PUB, run_page, seed_pub


class FakeCore:
    def __init__(self, owner="alice"):
        self.owner = owner
        self.declared, self.readings = {}, []
        self.registry = {}
        self.cfg = SimpleNamespace(owner=owner, gateway_account=None)
        self.lock = threading.Lock()

    def sensor_id(self, name):
        return f"{self.owner}/{name}"

    def declare(self, sid, kind, rtype, always=True):
        self.declared[sid] = (kind, rtype)

    def record(self, sid, reading, value=None):
        with self.lock:
            self.readings.append((sid, dict(reading), value))

    def relay(self, body):
        self.readings.append(("relay", body, None))


def wait_for(cond, timeout=5.0):
    end = time.time() + timeout
    while time.time() < end:
        if cond():
            return True
        time.sleep(0.02)
    return False


# ── sources list ─────────────────────────────────────────────────────────

def test_found_sources_are_not_on_and_off_sticks(tmp_path):
    sl = SourceList(tmp_path)
    s = sl.add_found(Found("gpsd", "127.0.0.1:2947", "gpsd"))
    sl.save()
    assert s.state == "found" and s.sensor.startswith("hook-gpsd-") and len(s.sensor) == 16
    assert sl.on() == []
    sl.set_state("gpsd", "on", contents=True)
    sl.set_state("gpsd@127.0.0.1:2947", "off")
    again = SourceList(tmp_path)
    assert again.sources["gpsd@127.0.0.1:2947"].state == "off"
    assert again.sources["gpsd@127.0.0.1:2947"].contents is False  # off clears contents
    # a later scan finding it again does not ask again or turn it on
    assert again.add_found(Found("gpsd", "127.0.0.1:2947", "gpsd")) is None


def test_sensor_names_are_stable_per_endpoint():
    assert base.sensor_name("gpsd", "a:1") == base.sensor_name("gpsd", "a:1")
    assert base.sensor_name("gpsd", "a:1") != base.sensor_name("gpsd", "b:1")


class Ticker(Adapter):
    name, title, register_type, kind = "ticker", "a test program", "test_type", "ticker"

    def __init__(self):
        self.started = 0

    def probe(self, hosts):
        return [Found(self.name, f"{h}:9", f"ticker at {h}") for h in hosts]

    def run(self, core, stop, source, ctx):
        self.started += 1
        sid = core.sensor_id(source.sensor)
        core.declare(sid, self.kind, self.register_type)
        while not stop.is_set():
            core.record(sid, {"tick": 1, "contents": source.contents}, 1.0)
            stop.wait(0.02)


def test_scan_adds_found_only(tmp_path, monkeypatch):
    t = Ticker()
    monkeypatch.setattr(hooks_pkg, "adapters", lambda: {"ticker": t})
    sl = SourceList(tmp_path)
    new = hooks_pkg.scan(sl, ["127.0.0.1", "10.0.0.2"])
    assert [s.id for s in new] == ["ticker@127.0.0.1:9", "ticker@10.0.0.2:9"]
    assert all(s.state == "found" for s in sl)
    assert hooks_pkg.scan(sl, ["127.0.0.1"]) == []  # listed endpoints are not probed again


def test_runner_follows_on_and_off(tmp_path):
    t = Ticker()
    sl = SourceList(tmp_path)
    sl.add_found(Found("ticker", "x:9", "ticker"))
    sl.save()
    core = FakeCore()
    runner = Runner(core, SourceList(tmp_path), SimpleNamespace(), poll=0.05,
                    adapters={"ticker": t})
    stop = threading.Event()
    th = threading.Thread(target=runner.run, args=(stop,), daemon=True)
    th.start()
    time.sleep(0.2)
    assert core.readings == []                      # found is not on: nothing recorded
    sl.set_state("ticker", "on")
    assert wait_for(lambda: len(core.readings) > 3)
    sl.set_state("ticker", "on", contents=True)     # changing contents restarts it
    assert wait_for(lambda: t.started == 2)
    assert wait_for(lambda: any(r[1]["contents"] for r in core.readings))
    sl.set_state("all", "off")                      # one tap off
    assert wait_for(lambda: "ticker@x:9" not in runner.running)
    n = len(core.readings)
    time.sleep(0.2)
    assert len(core.readings) == n                  # nothing after off
    runner.write_status()
    st = sl.read_status()["sources"]["ticker@x:9"]
    assert st["state"] == "off" and st["readings"] >= 4
    stop.set()
    th.join(2)


def test_runner_reports_missing_adapter(tmp_path):
    sl = SourceList(tmp_path)
    sl.add_found(Found("nosuch", "x:1", "?"))
    sl.set_state("nosuch", "on")
    r = Runner(FakeCore(), SourceList(tmp_path), SimpleNamespace(), adapters={})
    r.sync()
    assert "no adapter named nosuch" in r.status["nosuch@x:1"]["error"]


def test_bad_community_adapter_is_refused():
    class Bad(Adapter):
        name, register_type = "Bad Name", "x_y"
    with pytest.raises(ValueError):
        hooks_pkg.check(Bad())
    with pytest.raises(TypeError):
        hooks_pkg.check(object())
    hooks_pkg.check(Ticker())


def test_builtins_are_listed():
    names = set(hooks_pkg.adapters())
    assert {"meshtastic", "gpsd", "rtltcp", "reticulum", "adsb", "homeassistant"} <= names


# ── gpsd and rtl_tcp against fake servers ────────────────────────────────

def serve_once(payload_lines, banner=None):
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 0))
    srv.listen(5)
    port = srv.getsockname()[1]

    def loop():
        while True:
            try:
                c, _ = srv.accept()
            except OSError:
                return
            with c:
                try:
                    if banner:
                        c.sendall(banner)
                    for line in payload_lines:
                        c.sendall(line)
                    time.sleep(0.3)
                except OSError:
                    pass
    threading.Thread(target=loop, daemon=True).start()
    return srv, port


def test_gpsd_probe_and_run(monkeypatch):
    lines = [b'{"class":"VERSION","release":"3.25"}\n',
             b'{"class":"TPV","mode":1}\n',
             b'{"class":"SKY","satellites":[{"used":true},{"used":false}]}\n']
    srv, port = serve_once(lines)
    try:
        b = base.tcp_banner("127.0.0.1", port)
        assert b'"VERSION"' in b
        monkeypatch.setattr(base, "tcp_banner", lambda h, p, **k: b if p == 2947 else None)
        monkeypatch.setattr(builtin, "tcp_banner", lambda h, p, **k: b if p == 2947 else None)
        found = builtin.Gpsd().probe(["127.0.0.1"])
        assert found[0].endpoint == "127.0.0.1:2947" and "3.25" in found[0].title
        core, stop = FakeCore(), threading.Event()
        src = SimpleNamespace(sensor="hook-gpsd-abcdef", endpoint=f"127.0.0.1:{port}",
                              contents=False)
        th = threading.Thread(target=builtin.Gpsd().run, args=(core, stop, src, None), daemon=True)
        th.start()
        assert wait_for(lambda: any(r[1].get("k") == "sky" for r in core.readings))
        stop.set()
        th.join(3)
        tpv = [r for r in core.readings if r[1].get("k") == "tpv"][0]
        assert tpv[0] == "alice/hook-gpsd-abcdef" and tpv[2] == 1.0   # no fix is still a reading
        assert core.declared["alice/hook-gpsd-abcdef"] == ("gps", "gps")
    finally:
        srv.close()


def test_rtl_tcp_probe(monkeypatch):
    hdr = b"RTL0" + (5).to_bytes(4, "big") + (29).to_bytes(4, "big")
    monkeypatch.setattr(builtin, "tcp_banner", lambda h, p, **k: hdr if p == 1234 else None)
    f = builtin.RtlTcp().probe(["127.0.0.1"])
    assert f[0].endpoint == "127.0.0.1:1234" and "R820T" in f[0].title
    monkeypatch.setattr(builtin, "tcp_banner", lambda h, p, **k: b"HTTP/1.1")
    assert builtin.RtlTcp().probe(["127.0.0.1"]) == []


def test_rtl_tcp_run_passes_the_source_to_the_sdr_reader(monkeypatch):
    seen = {}
    from hone_meshtastic.readers import sdr
    monkeypatch.setattr(sdr, "run", lambda core, stop, ns: seen.update(vars(ns)))
    src = SimpleNamespace(sensor="hook-rtltcp-123456", endpoint="10.1.1.1:1234", contents=False)
    builtin.RtlTcp().run(FakeCore(), threading.Event(), src, SimpleNamespace(sdr_cycle=600))
    assert seen["sdr_sensor"] == "alice/hook-rtltcp-123456" and seen["sdr_host"] == "10.1.1.1"
    assert seen["sdr_port"] == 1234 and seen["sdr_source"] is None and seen["sdr_cycle"] == 600


# ── ADS-B and Home Assistant ─────────────────────────────────────────────

def test_adsb_file_source(tmp_path):
    f = tmp_path / "aircraft.json"
    f.write_text(json.dumps({"now": 1.0, "messages": 9, "aircraft": [{"hex": "abc123"}]}))
    core, stop = FakeCore(), threading.Event()
    src = SimpleNamespace(sensor="hook-adsb-aaaaaa", endpoint="file:" + str(f), contents=False)
    th = threading.Thread(target=builtin.Adsb().run,
                          args=(core, stop, src, SimpleNamespace(adsb_poll=0.05)), daemon=True)
    th.start()
    assert wait_for(lambda: len(core.readings) >= 2)
    f.write_text("{}")                                  # broken feeder: recorded as down
    assert wait_for(lambda: any(r[1].get("k") == "down" for r in core.readings))
    stop.set()
    th.join(2)
    first = core.readings[0]
    assert first[1]["n"] == 1 and first[1]["aircraft"][0]["hex"] == "abc123" and first[2] == 1.0


def test_homeassistant_keeps_people_out_by_default():
    states = [{"entity_id": "sensor.temp", "state": "21", "attributes": {"unit_of_measurement": "C"}},
              {"entity_id": "person.josh", "state": "home", "attributes": {}},
              {"entity_id": "device_tracker.phone", "state": "away", "attributes": {}}]
    assert [e["id"] for e in builtin.ha_entities(states, False)] == ["sensor.temp"]
    assert len(builtin.ha_entities(states, True)) == 3


# ── Meshtastic contents guardrail ────────────────────────────────────────

def test_mesh_text_is_withheld_unless_allowed(tmp_path):
    core = FakeCore()
    text = {"from": 1, "id": 7, "fromId": "!00000001", "rxSnr": 5.5, "channel": 0,
            "decoded": {"portnum": "TEXT_MESSAGE_APP", "text": "meet at 6", "payload": b"meet at 6"}}
    enc = {"from": 2, "id": 8, "encrypted": "c2VjcmV0", "rxRssi": -90}
    tel = {"from": 3, "id": 9, "decoded": {"portnum": "TELEMETRY_APP",
                                           "telemetry": {"deviceMetrics": {"batteryLevel": 80}}}}
    h = mesh.MeshHandler(core, "!a1b2c3d4", contents=False)
    for p in (text, enc, tel):
        h.on_packet(p)
    pk = [r[1]["packet"] for r in core.readings if "packet" in r[1]]
    assert "text" not in pk[0]["decoded"] and pk[0]["decoded"]["text_len"] == 9
    assert pk[0]["rxSnr"] == 5.5 and pk[0]["contents"] == "withheld"
    assert "encrypted" not in pk[1] and pk[1]["encrypted_len"] == 8
    assert pk[2]["decoded"]["telemetry"]["deviceMetrics"]["batteryLevel"] == 80
    assert text["decoded"]["text"] == "meet at 6"   # the original packet is untouched

    core2 = FakeCore()
    mesh.MeshHandler(core2, "!a1b2c3d4").on_packet(dict(text, id=99))  # legacy readers: as before
    assert core2.readings[0][1]["packet"]["decoded"]["text"] == "meet at 6"


def test_meshtastic_adapter_passes_contents(monkeypatch):
    seen = {}
    monkeypatch.setattr(mesh, "board_loop", lambda core, stop, target, ns:
                        seen.update(target=target, contents=ns.mesh_contents))
    src = SimpleNamespace(sensor="", endpoint="192.168.1.50:4403", contents=False)
    builtin.Meshtastic().run(FakeCore(), threading.Event(), src, SimpleNamespace(interval=300))
    assert seen == {"target": ("tcp", "192.168.1.50", 4403), "contents": False}


# ── Reticulum ────────────────────────────────────────────────────────────

def test_rns_unix_instances(tmp_path):
    f = tmp_path / "unix"
    f.write_text("Num RefCount Protocol Flags Type St Inode Path\n"
                 "0000: 00000002 00000000 00010000 0001 01 1234 @rns/default\n"
                 "0000: 00000002 00000000 00010000 0001 01 1235 @rns/default/rpc\n"
                 "0000: 00000002 00000000 00010000 0001 01 1236 /run/other.sock\n")
    assert reticulum._unix_instances(str(f)) == ["default"]


def test_rns_announce_withholds_app_data():
    r = reticulum.announce_reading(5.0, b"\x01\x02", b"Josh's phone", 2, contents=False)
    assert r == {"k": "announce", "t": 5, "dest": "0102", "hops": 2, "app_data_len": 12}
    assert reticulum.announce_reading(5.0, b"\x01", b"x", 1, contents=True)["app_data"] == b"x"


def fake_rns(monkeypatch, shared=True):
    handlers = []
    RNS = types.ModuleType("RNS")
    RNS.LOG_WARNING = 2

    class Transport:
        register_announce_handler = staticmethod(handlers.append)
        deregister_announce_handler = staticmethod(handlers.remove)
        hops_to = staticmethod(lambda d: 3)

    class Ret:
        def __init__(self, configdir=None, loglevel=None, require_shared_instance=False):
            assert require_shared_instance is True   # never start interfaces of our own
            self.is_connected_to_shared_instance = shared

        def get_interface_stats(self):
            return {"interfaces": [{"name": "RNodeInterface[LoRa]", "status": True, "rxb": 10,
                                    "txb": 2, "rssi": -101, "hash": b"\xaa"}],
                    "rxb": 10, "txb": 2}

        def get_path_table(self, max_hops=None):
            return [{"hash": b"\x0f", "hops": 1, "via": b"\x0e", "interface": "x",
                     "expires": 9, "state": 0}]

    RNS.Transport, RNS.Reticulum = Transport, Ret
    monkeypatch.setitem(sys.modules, "RNS", RNS)
    monkeypatch.setattr(reticulum.Reticulum, "_rns", None)
    monkeypatch.setattr(reticulum.Reticulum, "probe", lambda self, hosts: [1])
    return handlers


def test_rns_run_records_stats_and_announces(monkeypatch):
    handlers = fake_rns(monkeypatch)
    core, stop = FakeCore(), threading.Event()
    src = SimpleNamespace(sensor="hook-reticulum-abcdef", endpoint="rns:default", contents=False)
    th = threading.Thread(target=reticulum.Reticulum().run,
                          args=(core, stop, src, SimpleNamespace(rns_stats=300)), daemon=True)
    th.start()
    assert wait_for(lambda: handlers and any(r[1].get("k") == "stats" for r in core.readings))
    handlers[0].received_announce(b"\xbe\xef", None, b"name")
    assert wait_for(lambda: any(r[1].get("k") == "announce" for r in core.readings))
    stop.set()
    th.join(3)
    assert handlers == []                                  # deregistered when turned off
    st = [r for r in core.readings if r[1].get("k") == "stats"][0]
    assert st[1]["interfaces"][0]["rssi"] == -101 and st[1]["interfaces"][0]["hash"] == "aa"
    assert st[1]["paths"][0] == {"dest": "0f", "hops": 1, "via": "0e", "interface": "x",
                                 "expires": 9, "state": 0} and st[2] == 1.0
    ann = [r for r in core.readings if r[1].get("k") == "announce"][0][1]
    assert ann["dest"] == "beef" and ann["hops"] == 3 and "app_data" not in ann
    assert core.declared["alice/hook-reticulum-abcdef"] == ("reticulum", "mesh_network")


def test_rns_refuses_to_run_standalone(monkeypatch):
    fake_rns(monkeypatch, shared=False)
    core, stop = FakeCore(), threading.Event()
    src = SimpleNamespace(sensor="hook-reticulum-abcdef", endpoint="rns:default", contents=False)
    th = threading.Thread(target=reticulum.Reticulum().run,
                          args=(core, stop, src, SimpleNamespace()), daemon=True)
    th.start()
    assert wait_for(lambda: any("shared instance" in r[1].get("error", "") for r in core.readings))
    stop.set()
    th.join(3)


# ── command line and join ────────────────────────────────────────────────

def run_cli(tmp_path, *argv):
    out = []
    import builtins
    orig = builtins.print
    builtins.print = lambda *a, **k: out.append(" ".join(str(x) for x in a))
    try:
        rc = cli.main(["--data-dir", str(tmp_path), "--owner", "alice", *argv])
    finally:
        builtins.print = orig
    return rc, "\n".join(out)


def test_cli_add_on_off_list(tmp_path):
    rc, out = run_cli(tmp_path, "hooks", "add", "gpsd", "10.0.0.5:2947")
    assert rc == 0 and "added gpsd@10.0.0.5:2947" in out
    rc, out = run_cli(tmp_path, "hooks", "on", "all")
    assert rc == 2                                       # each source is its own choice
    rc, out = run_cli(tmp_path, "hooks", "on", "gpsd")
    assert "gpsd@10.0.0.5:2947: on" in out
    rc, out = run_cli(tmp_path, "hooks", "list")
    assert "[ON ] gpsd@10.0.0.5:2947" in out and "alice/hook-gpsd-" in out
    rc, out = run_cli(tmp_path, "hooks", "off", "all")
    assert "gpsd@10.0.0.5:2947: off" in out
    rc, out = run_cli(tmp_path, "hooks", "on", "nothing-like-this")
    assert rc == 1


def test_join_request_carries_hook_sensors_and_page_signs_them(tmp_path):
    from hone_meshtastic.hooks.cli import join_extras
    sl = SourceList(tmp_path)
    sl.add_found(Found("gpsd", "127.0.0.1:2947", "gpsd"))
    sl.add_found(Found("reticulum", "rns:default", "rnsd"))
    sl.add_found(Found("adsb", "file:/run/readsb/aircraft.json", "adsb"))
    sl.add_found(Found("meshtastic", "serial:/dev/ttyACM0", "radio"), self_named=True)
    sl.save()
    sl.set_state("gpsd", "on")
    sl.set_state("reticulum", "on")
    sl.set_state("meshtastic", "on")
    extras = join_extras(tmp_path, "alice")
    assert sorted(e["sensor_type"] for e in extras) == ["gps", "mesh_network"]   # adsb not on
    sensors = join.hook_sensors("alice", extras)
    req = join.build_request(chain_id="hone", owner="alice", node_url="https://honemesh.net/chain",
                             bridge_pubkey=BRIDGE_PUB, account_exists=False, posting_pub=None,
                             sensors=sensors)
    code = join.encode_code(join.REQ_PREFIX, req)
    sigs = run_page(code)
    assert sigs.startswith("HONE-JOIN-SIGS "), sigs
    plan = join.check_signatures(req, code, join.decode_code(join.SIG_PREFIX, sigs))
    from test_join import FakeNode
    node = FakeNode()
    join.submit(node, req, plan, tmp_path, wait=lambda *a: None, say=lambda *_: None)
    regs = [b for p, b in node.posts if p == "/api/sensor/register"]
    assert {b["metadata"]["hook"] for b in regs} == {"gpsd", "reticulum"}
    assert all(s["sensor_id"] in Registry(tmp_path) for s in sensors)


def test_join_rejects_foreign_or_odd_hook_sensors():
    with pytest.raises(join.JoinError):
        join.hook_sensors("alice", [{"sensor_id": "bob/hook-gpsd-abcdef", "sensor_type": "gps"}])
    with pytest.raises(join.JoinError):
        join.hook_sensors("alice", [{"sensor_id": "alice/anything", "sensor_type": "gps"}])


def test_page_refuses_a_wrong_type_for_a_builtin_hook():
    sensors = [{"sensor_id": "alice/hook-gpsd-abcdef", "sensor_type": "currency",
                "kind": "gps", "hook": "gpsd", "label": "gpsd"}]
    req = join.build_request(chain_id="hone", owner="alice", node_url="u", bridge_pubkey=BRIDGE_PUB,
                             account_exists=False, posting_pub=None, sensors=sensors)
    assert run_page(join.encode_code(join.REQ_PREFIX, req)).startswith("ERROR Unexpected sensor")
