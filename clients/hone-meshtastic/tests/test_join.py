"""join: request code -> join.html signs (run in Node) -> join finish checks and submits."""

import json
import re
import shutil
import subprocess
from pathlib import Path

import pytest
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

from hone_meshtastic import join, wire
from hone_meshtastic.core import Registry

PAGE = Path(__file__).resolve().parents[1] / "web" / "join.html"
BRIDGE = Ed25519PrivateKey.generate()
BRIDGE_PUB = BRIDGE.public_key().public_bytes(serialization.Encoding.Raw,
                                              serialization.PublicFormat.Raw).hex()


def seed_pub(k):
    seed = k.private_bytes(serialization.Encoding.Raw, serialization.PrivateFormat.Raw,
                           serialization.NoEncryption()).hex()
    pub = k.public_key().public_bytes(serialization.Encoding.Raw,
                                      serialization.PublicFormat.Raw).hex()
    return seed, pub


def make_request(exists, posting_pub=None, owner="alice"):
    boards = [{"board": "!a1b2c3d4", "hw": "THINKNODE_M5"}]
    sensors = join.mesh_sensors(owner, boards, join.parse_extra(["!0badcafe"]))
    req = join.build_request(chain_id="hone", owner=owner, node_url="https://honemesh.net/chain",
                             bridge_pubkey=BRIDGE_PUB, account_exists=exists,
                             posting_pub=posting_pub, sensors=sensors)
    return req, join.encode_code(join.REQ_PREFIX, req)


def run_page(req_code, posting_seed=None):
    """Run join.html's core script in Node, as the browser would."""
    if not shutil.which("node"):
        pytest.skip("node not installed")
    core = re.search(r'<script id="core">(.*?)</script>', PAGE.read_text(), re.S).group(1)
    js = core + """
(async () => {
  const [reqText, seed] = JSON.parse(process.argv[1]);
  const req = HoneJoin.checkRequest(HoneJoin.decodeCode("HONE-JOIN-REQ", reqText));
  let roles;
  if (seed) roles = {posting: await HoneJoin.importSeed(seed)};
  else { roles = {}; for (const r of HoneJoin.ROLES) roles[r] = await HoneJoin.newKey(); }
  console.log(await HoneJoin.signAll(req, reqText, roles));
})().catch(e => { console.log("ERROR " + e.message); });
"""
    out = subprocess.run(["node", "-e", js, json.dumps([req_code, posting_seed])],
                         capture_output=True, text=True, timeout=60)
    return out.stdout.strip()


def test_messages_match_python():
    if not shutil.which("node"):
        pytest.skip("node not installed")
    core = re.search(r'<script id="core">(.*?)</script>', PAGE.read_text(), re.S).group(1)
    keys = {"posting": "c" * 64, "owner": "a" * 64, "memo": "d" * 64, "active": "b" * 64}
    js = core + """
const k = %s;
console.log(JSON.stringify([HoneJoin.registerMsg("hone","alice/mesh-a1b2c3d4-heard","alice","mesh_radio"),
  HoneJoin.keyRegisterMsg("hone","alice/mesh-a1b2c3d4-heard","alice","%s"),
  HoneJoin.accountCreateMsg("hone","alice",k)]));
""" % (json.dumps(keys), BRIDGE_PUB)
    got = json.loads(subprocess.run(["node", "-e", js], capture_output=True, text=True).stdout)
    assert got == [
        wire.sensor_register_message("hone", "alice/mesh-a1b2c3d4-heard", "alice", "mesh_radio"),
        wire.sensor_key_register_message("hone", "alice/mesh-a1b2c3d4-heard", "alice", BRIDGE_PUB),
        join.account_create_message("hone", "alice", keys)]
    # Same shape as the node's canonical_signing_message for AccountCreate.
    assert got[2].startswith('{"chain_id":"hone","type":"ACCOUNT_CREATE","account":"alice",'
                             '"keys":{"active":')
    assert got[2].endswith('"chain_proofs":[],"funded_by":null}')


def test_page_refuses_requests_for_other_things():
    req, _ = make_request(False)
    req["sensors"][0]["sensor_id"] = "bob/mesh-a1b2c3d4-heard"
    bad = join.encode_code(join.REQ_PREFIX, req)
    assert run_page(bad).startswith("ERROR Unexpected sensor")


class FakeNode:
    def __init__(self, accounts=None):
        self.base_url = "https://honemesh.net/chain"
        self.accounts = dict(accounts or {})
        self.sensors = {}
        self.posts = []
        self.pending = {}

    def get(self, path):
        if path.startswith("/api/account/"):
            a = self.accounts.get(path.rsplit("/", 1)[1])
            return (200, {"account": "x", "keys": a}) if a else (404, None)
        if path.startswith("/api/entry/"):
            h = path.split("/")[3]
            return 200, {"hash": h, "status": "committed"}
        if path.startswith("/api/sensor/"):
            return 404, None
        return 404, None

    def post(self, path, body):
        self.posts.append((path, body))
        if path == "/api/account/create":
            self.accounts[body["account"]] = body["keys"]
        return 200, {"accepted": True, "hash": "h%d" % len(self.posts), "status": "pending"}


def test_new_account_end_to_end(tmp_path):
    req, code = make_request(False)
    sigs = run_page(code)
    assert sigs.startswith("HONE-JOIN-SIGS ")
    plan = join.check_signatures(req, code, join.decode_code(join.SIG_PREFIX, sigs))
    node = FakeNode()
    waited = []
    join.submit(node, req, plan, tmp_path, wait=lambda c, h, w: waited.append(w),
                say=lambda *_: None)
    paths = [p for p, _ in node.posts]
    assert paths[0] == "/api/account/create"
    assert paths.count("/api/sensor/register") == 3      # heard + device + position
    assert paths.count("/api/sensor/key-register") == 3
    assert waited[0] == "account alice"
    reg = Registry(tmp_path)
    assert "alice/mesh-a1b2c3d4-heard" in reg and "alice/mesh-0badcafe-position" in reg


def test_existing_account_and_wrong_key(tmp_path):
    seed, pub = seed_pub(Ed25519PrivateKey.generate())
    req, code = make_request(True, pub)
    plan = join.check_signatures(req, code, join.decode_code(join.SIG_PREFIX, run_page(code, seed)))
    node = FakeNode({"alice": {"posting": pub}})
    join.submit(node, req, plan, tmp_path, wait=lambda *a: None, say=lambda *_: None)
    assert all(p != "/api/account/create" for p, _ in node.posts)
    other, _ = seed_pub(Ed25519PrivateKey.generate())
    assert run_page(code, other).startswith("ERROR This is not alice's posting key")


def test_finish_rejects_tampering():
    req, code = make_request(False)
    sigs = join.decode_code(join.SIG_PREFIX, run_page(code))
    # signatures for another request
    _, other_code = make_request(False, owner="carol")
    with pytest.raises(join.JoinError, match="different request"):
        join.check_signatures(req, other_code, sigs)
    # a swapped bridge key no longer matches the signed key registration
    req2 = dict(req, bridge_pubkey="0" * 64)
    with pytest.raises(join.JoinError, match="does not match"):
        join.check_signatures(req2, code, sigs)


def test_codes_survive_line_wrapping():
    req, code = make_request(False)
    wrapped = "\n".join(code[i:i + 60] for i in range(0, len(code), 60))
    assert join.decode_code(join.REQ_PREFIX, wrapped) == req
    assert join.request_id(wrapped) == join.request_id(code)


def test_names_and_extra_nodes():
    with pytest.raises(join.JoinError):
        join.check_account_name("Al")
    with pytest.raises(join.JoinError):
        join.parse_extra(["not-a-node"])
    assert join.parse_extra(["0badcafe:env"]) == [("!0badcafe", "env")]


def test_targets():
    from hone_meshtastic.readers import mesh
    assert mesh.parse_target("ble:AA:BB:CC:DD:EE:FF") == ("ble", "AA:BB:CC:DD:EE:FF", 0)
    assert mesh.parse_target("/dev/ttyACM0") == ("serial", "/dev/ttyACM0", 0)
    assert mesh.parse_target("192.168.1.50") == ("tcp", "192.168.1.50", 4403)
    assert mesh.expand_targets(None, "auto") == [("serial", "auto", 0)]
    assert mesh.expand_targets("serial:/dev/ttyUSB0,10.0.0.2:4403") == [
        ("serial", "/dev/ttyUSB0", 0), ("tcp", "10.0.0.2", 4403)]


def test_request_command_with_a_fake_radio(tmp_path, monkeypatch):
    from types import SimpleNamespace
    from hone_meshtastic.readers import mesh
    from hone_meshtastic.signer import Signer

    class Radio:
        myInfo = SimpleNamespace(my_node_num=0xA1B2C3D4)
        def getMyNodeInfo(self):
            return {"user": {"hwModel": "THINKNODE_M5", "longName": "roof"}}
        def close(self):
            pass

    monkeypatch.setattr(mesh, "open_interface", lambda *t: Radio())
    signer = Signer.generate(tmp_path / "bridge.key")
    args = SimpleNamespace(owner="Alice", also=["!0badcafe:device"], data_dir=str(tmp_path))
    lines = []
    rc = join.cmd_request(args, signer, FakeNode(), "hone", [("serial", "/dev/ttyACM0", 0)],
                          say=lines.append)
    assert rc == 0
    code = (tmp_path / "to-sign" / "join-request.txt").read_text().strip()
    req = join.decode_code(join.REQ_PREFIX, code)
    assert req["owner"] == "alice" and req["account"] == {"exists": False, "posting_pub": None}
    assert [s["sensor_id"] for s in req["sensors"]] == [
        "alice/mesh-a1b2c3d4-heard", "alice/mesh-0badcafe-device"]
    assert req["bridge_pubkey"] == signer.public_key_hex
