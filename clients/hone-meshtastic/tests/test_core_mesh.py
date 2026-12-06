import json
import threading
import time
from types import SimpleNamespace

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
from meshtastic.protobuf import channel_pb2

from hone_meshtastic import wire
from hone_meshtastic.core import Core, CoreConfig, Registry, jsonable
from hone_meshtastic.readers import mesh
from hone_meshtastic.signer import Signer

NOW = 1_800_000_000


def verify(pub_hex, msg, sig_hex):
    Ed25519PublicKey.from_public_bytes(bytes.fromhex(pub_hex)).verify(
        bytes.fromhex(sig_hex), msg.encode())


@pytest.fixture
def env(tmp_path):
    signer = Signer.generate(tmp_path / "bridge.key")
    reg = Registry(tmp_path)
    sent, held = [], []
    core = Core(CoreConfig("josh", "hone-testnet", tmp_path, gateway_account="nebra-op"),
                signer, reg, lambda p, b: sent.append(b), lambda p, b: held.append(b),
                now=lambda: NOW)
    return SimpleNamespace(core=core, reg=reg, sent=sent, held=held, signer=signer, dir=tmp_path)


# ── core ─────────────────────────────────────────────────────────────────

def test_quiet_interval_still_commits(env):
    env.core.declare("josh/grouchly-gps", "gps", "gps", always=True)
    env.reg.add("josh/grouchly-gps", "gps", env.signer.public_key_hex)
    env.core.flush()
    body = env.sent[0]
    assert body["reading_count"] == 1 and "value" not in body
    batch = json.loads((env.dir / "batches" / f"{body['batch_hash']}.json").read_text())
    q = batch["readings"][0]
    assert q["t"] == NOW and q["quiet"] is True and q["observed_at"] == NOW * 1000 and q["no_fix"] is True
    msg = wire.sensor_data_commit_message("hone-testnet", "josh/grouchly-gps", "josh",
                                          body["batch_hash"], 1, "sampled")
    verify(env.signer.public_key_hex, msg, body["signature"])


def test_unenrolled_commits_are_held_not_dropped(env):
    env.core.declare("josh/x", "gps", "gps")
    env.core.record("josh/x", {"mode": 1}, value=None)
    env.core.flush()
    assert env.sent == [] and env.held[0]["sensor_id"] == "josh/x"


def test_values_average_and_batches_reset(env):
    env.core.declare("josh/x", "env", "environment", always=False)
    env.reg.add("josh/x", "env", "k")
    env.core.record("josh/x", {"temperature": 20}, 20)
    env.core.record("josh/x", {"temperature": 22}, 22)
    assert env.core.flush() == 1 and env.core.flush() == 0
    assert env.sent[0]["value"] == 21.0 and env.sent[0]["reading_count"] == 2


def test_record_requires_declare(env):
    with pytest.raises(KeyError):
        env.core.record("josh/nope", {})


def test_jsonable_handles_bytes_and_protobufs():
    out = jsonable({"raw": object(), "decoded": {"payload": b"\x01\x02", "raw": 1, "x": [b"a"]}})
    assert out == {"decoded": {"payload": "base64:AQI=", "x": ["base64:YQ=="]}}


# ── mesh handler ─────────────────────────────────────────────────────────

def telemetry(node, pid, temp):
    return {"from": int(node[1:], 16), "fromId": node, "id": pid, "rxSnr": 6.0,
            "decoded": {"portnum": "TELEMETRY_APP", "payload": b"\x00",
                        "telemetry": {"time": NOW, "environmentMetrics": {"temperature": temp}}}}


def test_board_records_every_packet_and_quiet(env):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", 1, now=lambda: NOW)
    sid = "josh/mesh-a35ac7e4-heard"
    env.reg.add(sid, "heard", env.signer.public_key_hex)
    env.core.flush()  # nothing heard yet: quiet
    h.on_packet(telemetry("!ba0a157b", 1, 20.0))
    h.on_packet(telemetry("!ba0a157b", 1, 20.0))  # duplicate delivery
    h.on_packet({"from": 5, "fromId": "!00000005", "id": 2,
                 "decoded": {"portnum": "NODEINFO_APP", "user": {"id": "!00000005"}}})
    h.snapshot({"!ba0a157b": {"num": 1, "user": {"id": "!ba0a157b", "hwModel": "TRACKER_T1000_E"},
                              "snr": 7.0}})
    env.core.flush()
    quiet, busy = env.sent
    assert quiet["reading_count"] == 1
    assert busy["reading_count"] == 3
    batch = json.loads((env.dir / "batches" / f"{busy['batch_hash']}.json").read_text())
    ports = [r["packet"]["decoded"]["portnum"] for r in batch["readings"] if "packet" in r]
    assert ports == ["TELEMETRY_APP", "NODEINFO_APP"]
    assert batch["readings"][2]["nodes"][0]["hwModel"] == "TRACKER_T1000_E"


def test_sensecap_gets_its_own_sensors_once_enrolled(env):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", 1, now=lambda: NOW)
    h.on_packet(telemetry("!ba0a157b", 1, 20.0))  # not enrolled: only on the board sensor
    assert "josh/mesh-ba0a157b-env" not in env.core.sensors
    env.reg.add("josh/mesh-ba0a157b-env", "env", env.signer.public_key_hex)
    env.reg.add("josh/mesh-ba0a157b-position", "position", env.signer.public_key_hex)
    h.on_packet(telemetry("!ba0a157b", 2, 22.0))
    # a position with no fix is still a reading
    h.on_packet({"from": 0xba0a157b, "fromId": "!ba0a157b", "id": 3,
                 "decoded": {"portnum": "POSITION_APP", "position": {"time": NOW}}})
    env.core.flush()
    by_id = {b["sensor_id"]: b for b in env.sent}
    assert by_id["josh/mesh-ba0a157b-env"]["value"] == 22.0
    assert by_id["josh/mesh-ba0a157b-position"]["reading_count"] == 1
    assert "josh/mesh-a35ac7e4-heard" in [b["sensor_id"] for b in env.held]


def test_signed_mesh_packet_is_relayed_untouched(env, tmp_path):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", 1)
    dev = Signer.generate(tmp_path / "device.key")
    hsh = "cd" * 32
    msg = wire.sensor_data_commit_message("hone-testnet", "ana/flip", "ana", hsh, 1, "event")
    text = wire.encode_mesh_packet(wire.SignedReading("ana/flip", "ana", hsh, 1, "event",
                                                      dev.sign_hex(msg), 3.0))
    pkt = {"from": 1, "fromId": "!00000001", "id": 5, "channel": 1,
           "decoded": {"portnum": "TEXT_MESSAGE_APP", "text": text}}
    h.on_packet(pkt)
    h.on_packet({**pkt, "id": 6, "channel": 0})  # other channel: recorded, not relayed
    assert len(env.sent) == 1 and env.sent[0]["gateway_account"] == "nebra-op"
    verify(dev.public_key_hex, msg, env.sent[0]["signature"])


def test_bad_hone_packet_counted(env):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", 1)
    h.on_packet({"from": 1, "id": 7, "channel": 1, "decoded": {
        "portnum": "TEXT_MESSAGE_APP", "text": '{"h":1,"s":"x"}'}})
    assert env.sent == [] and h.stats["bad_hone_packets"] == 1


@pytest.mark.parametrize("t,expected", [
    ("100.90.146.17:4403", ("tcp", "100.90.146.17", 4403)),
    ("meshbox", ("tcp", "meshbox", 4403)),
    ("serial:COM3", ("serial", "COM3", 0)),
    ("serial:", ("serial", "auto", 0)),
])
def test_parse_target(t, expected):
    assert mesh.parse_target(t) == expected


# ── board loop against a fake TCP board, real pubsub ─────────────────────

class FakeIface:
    def __init__(self):
        self.myInfo = SimpleNamespace(my_node_num=0xa35ac7e4)
        chans = [channel_pb2.Channel(index=i, role=channel_pb2.Channel.Role.PRIMARY if i == 0
                                     else channel_pb2.Channel.Role.DISABLED) for i in range(8)]
        self.localNode = SimpleNamespace(channels=chans, writeChannel=lambda i: None)
        self.nodes = {"!ba0a157b": {"num": 1, "user": {"id": "!ba0a157b"}}}
        self.closed = False

    def close(self):
        self.closed = True


def test_board_loop_wires_packets_from_its_own_interface(env, monkeypatch):
    from pubsub import pub
    fake, other = FakeIface(), FakeIface()
    monkeypatch.setattr(mesh, "open_interface", lambda *a: fake)
    args = SimpleNamespace(channel="hone", psk="default", manage_channel=False, interval=300)
    stop = threading.Event()
    t = threading.Thread(target=mesh.board_loop,
                         args=(env.core, stop, ("tcp", "100.90.146.17", 4403), args))
    t.start()
    sid = "josh/mesh-a35ac7e4-heard"
    for _ in range(50):
        if sid in env.core.sensors:
            break
        time.sleep(0.05)
    time.sleep(0.1)
    pub.sendMessage("meshtastic.receive", packet=telemetry("!ba0a157b", 9, 19.0), interface=fake)
    pub.sendMessage("meshtastic.receive", packet=telemetry("!ba0a157b", 10, 19.0), interface=other)
    stop.set()
    t.join(5)
    assert fake.closed
    readings = env.core.sensors[sid].readings
    assert [("nodes" in r) or r["packet"]["id"] for r in readings] == [True, 9]


class TestIface(FakeIface):
    def __init__(self, ack_from):
        super().__init__()
        self._acknowledgment = SimpleNamespace(receivedAck=False, receivedNak=False,
                                               receivedImplAck=False)
        self.ack_from = ack_from
        self.onResponseTraceRoute = lambda p: None

    def sendText(self, text, destinationId, wantAck, onResponse, channelIndex):
        onResponse({"from": self.ack_from, "fromId": "!%08x" % self.ack_from,
                    "decoded": {"routing": {"errorReason": "NONE"}}})

    def waitForAckNak(self):
        pass

    def sendTraceRoute(self, dest, hopLimit, channelIndex=0):
        self.onResponseTraceRoute({"decoded": {"traceroute": {"snrTowards": [28], "snrBack": [35]}}})


@pytest.mark.parametrize("ack_from,delivered,code", [(0xba0a157b, True, 0), (0xa35ac7e4, False, 1)])
def test_mesh_test_command(monkeypatch, capsys, ack_from, delivered, code):
    from hone_meshtastic import cli
    monkeypatch.setattr(mesh, "open_interface", lambda *a: TestIface(ack_from))
    rc = cli.main(["test", "--mesh-host", "100.90.146.17:4403", "--to", "!ba0a157b"])
    out = json.loads(capsys.readouterr().out)
    assert rc == code and out["message"]["delivered"] is delivered
    assert out["from"] == "!a35ac7e4" and out["traceroute"]["ok"]


# ── observation: every reading says when, through what, and where ───────────

def test_reading_carries_observed_at_device_and_no_fix(env):
    env.core.declare("josh/sdr", "sdr", "sdr")
    env.core.record("josh/sdr", {"k": "scan", "t": NOW - 5})
    r = env.core.sensors["josh/sdr"].readings[0]
    assert r["observed_at"] == (NOW - 5) * 1000
    assert r["device"] == {"id": env.signer.public_key_hex[:16], "model": "hone-meshtastic", "transport": "sdr"}
    assert r["no_fix"] is True and r["last_fix_age_s"] is None


def test_gpsd_fix_is_attached_then_ages_out(env):
    env.core.declare("josh/gps", "gps", "gps")
    env.core.declare("josh/sdr", "sdr", "sdr")
    env.core.record("josh/gps", {"k": "tpv", "mode": 3, "lat": 1.23456, "lon": 2.34567, "epx": 4, "epy": 6, "t": NOW})
    env.core.record("josh/sdr", {"t": NOW + 60})
    env.core.record("josh/sdr", {"t": NOW + 3600})
    fresh, old = env.core.sensors["josh/sdr"].readings
    assert fresh["fix"] == {"lat": 1.23, "lon": 2.35, "blurred_deg": 0.01, "acc_m": 6.0, "src": "gpsd", "age_s": 60}
    assert old["no_fix"] is True and old["last_fix_age_s"] == 3600


def test_fixed_station_and_quiet_readings(env):
    env.core.cfg.fixed_fix = (10.123456, 20.987654, 50.0)
    env.core.declare("josh/q", "gps", "gps", always=True)
    env.core.flush()
    batch = json.loads((env.dir / "batches" / f"{env.held[0]['batch_hash']}.json").read_text())
    q = batch["readings"][0]
    assert q["quiet"] and q["observed_at"] == NOW * 1000 and q["fix"]["src"] == "fixed"
    assert (q["fix"]["lat"], q["fix"]["lon"]) == (10.12, 20.99)  # never the exact spot


def test_refuses_reading_without_time_or_device(env):
    from hone_meshtastic.core import MissingObservation
    env.core.declare("josh/x", "sdr", "sdr", device={"id": "", "model": "m", "transport": "t"})
    with pytest.raises(MissingObservation):
        env.core.record("josh/x", {"t": NOW})
    env.core.declare("josh/y", "sdr", "sdr")
    with pytest.raises(MissingObservation):
        env.core.record("josh/y", {"t": 0})
    assert env.core.sensors["josh/x"].readings == [] and env.core.sensors["josh/y"].readings == []


def test_mesh_readings_name_the_board(env):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", now=lambda: NOW)
    h.on_packet({"from": 1, "id": 9, "rxTime": NOW - 30, "decoded": {"portnum": "NODEINFO_APP"}})
    r = env.core.sensors[h.heard_sensor].readings[0]
    assert r["device"] == {"id": "!a35ac7e4", "model": "meshtastic", "transport": "lora+tcp"}
    assert r["observed_at"] == NOW * 1000 and r["device_time"] == (NOW - 30) * 1000


def test_mesh_packet_keeps_board_time_and_offset(env):
    h = mesh.MeshHandler(env.core, "!a35ac7e4", now=lambda: NOW)
    h.on_packet({"from": 1, "id": 10, "rxTime": NOW - 30, "decoded": {"portnum": "NODEINFO_APP"}})
    h.on_packet({"from": 1, "id": 11, "decoded": {"portnum": "NODEINFO_APP"}})
    a, b = env.core.sensors[h.heard_sensor].readings
    assert a["device_time"] == (NOW - 30) * 1000 and a["received_at"] == NOW * 1000
    assert a["clock_offset_ms"] == -30_000 and a["observed_at"] == NOW * 1000
    assert b["device_time"] is None and "clock_offset_ms" not in b


def test_commit_carries_heard_at_signed_by_the_bridge(env):
    env.core.cfg.fixed_fix = (10.123456, 20.987654, 50.0)
    env.core.declare("josh/h", "gps", "gps", always=True)
    env.core.flush()
    st = env.held[0]["heard_at"]
    assert st["key"] == "device" and st["pub"] == env.signer.public_key_hex
    verify(st["pub"], st["payload"], st["sig"])
    p = json.loads(st["payload"])
    assert p["kind"] == "heard_at" and p["gw"] == "josh" and p["batch_hash"] == env.held[0]["batch_hash"]
    assert p["observed_at"] == NOW * 1000 and p["device"]["model"] == "hone-meshtastic"
    import h3
    assert h3.get_resolution(p["cell"]) == 7 and "fix" not in p


def test_heard_at_without_fix_says_no_fix(env):
    env.core.declare("josh/n", "gps", "gps", always=True)
    env.core.flush()
    p = json.loads(env.held[0]["heard_at"]["payload"])
    assert p["no_fix"] is True and "cell" not in p
