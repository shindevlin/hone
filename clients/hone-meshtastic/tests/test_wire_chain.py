import json
from pathlib import Path

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

from hone_meshtastic import wire
from hone_meshtastic.chain import Spool, classify
from hone_meshtastic.signer import Signer


def verify(pub_hex, msg, sig_hex):
    Ed25519PublicKey.from_public_bytes(bytes.fromhex(pub_hex)).verify(
        bytes.fromhex(sig_hex), msg.encode())


# ── wire ─────────────────────────────────────────────────────────────────

def test_commit_message_matches_node_test_vector():
    # rust/hone-node/src/tx.rs: the SENSOR_DATA_COMMIT canonical-message test
    expected = ('{"chain_id":"hone","type":"SENSOR_DATA_COMMIT","sensor_id":"phone-gnss",'
                '"owner":"josh","batch_hash":"abc123","reading_count":42,'
                '"sensor_type":"continuous","signed_by":"josh"}')
    assert wire.sensor_data_commit_message("hone", "phone-gnss", "josh", "abc123", 42,
                                           "continuous") == expected


def test_register_and_key_messages_field_order():
    assert wire.sensor_register_message("hone", "s", "o", "gps") == (
        '{"chain_id":"hone","type":"SENSOR_REGISTER","sensor_id":"s","owner":"o",'
        '"sensor_type":"gps","location":null,"signed_by":"o"}')
    assert wire.sensor_key_register_message("hone", "s", "o", "ab") == (
        '{"chain_id":"hone","type":"SENSOR_KEY_REGISTER","sensor_id":"s","owner":"o",'
        '"device_pubkey":"ab","signed_by":"o"}')


def test_mesh_packet_round_trip_and_fits_radio(tmp_path):
    s = Signer.generate(tmp_path / "k")
    h = "ab" * 32
    msg = wire.sensor_data_commit_message("hone", "josh/flipper-subghz", "josh", h, 3, "sampled")
    r = wire.SignedReading("josh/flipper-subghz", "josh", h, 3, "sampled", s.sign_hex(msg), -92.5)
    text = wire.encode_mesh_packet(r)
    assert len(text.encode()) <= 228
    back = wire.parse_mesh_packet(text)
    assert back == r
    verify(s.public_key_hex, msg, back.signature)


def test_mesh_packet_accepts_hex_fields():
    pkt = json.dumps({"h": 1, "s": "a/b", "o": "a", "b": "00" * 32, "g": "11" * 64})
    r = wire.parse_mesh_packet(pkt)
    assert r.batch_hash == "00" * 32 and r.signature == "11" * 64 and r.reading_count == 1


@pytest.mark.parametrize("text", ["hello mesh", "", "{not json", '{"x":1}', "[1,2]"])
def test_chat_is_not_a_hone_packet(text):
    assert wire.parse_mesh_packet(text) is None


@pytest.mark.parametrize("pkt", [
    {"h": 2, "s": "a/b", "o": "a", "b": "00" * 32, "g": "11" * 64},
    {"h": 1, "o": "a", "b": "00" * 32, "g": "11" * 64},
    {"h": 1, "s": "a/b", "o": "a", "b": "00" * 31, "g": "11" * 64},
    {"h": 1, "s": "a/b", "o": "a", "b": "00" * 32, "g": "zz"},
    {"h": 1, "s": "a/b", "o": "a", "b": "00" * 32, "g": "11" * 64, "n": 0},
    {"h": 1, "s": "a/b", "o": "a", "b": "00" * 32, "g": "11" * 64, "v": "hot"},
])
def test_malformed_hone_packets_raise(pkt):
    with pytest.raises(wire.PacketError):
        wire.parse_mesh_packet(json.dumps(pkt))


# ── spool ────────────────────────────────────────────────────────────────

class FakeClient:
    def __init__(self, answers):
        self.answers = list(answers)
        self.calls = []

    def post(self, path, body):
        self.calls.append(path)
        a = self.answers.pop(0)
        if isinstance(a, Exception):
            raise a
        return a


def test_classify():
    assert classify(200, {"accepted": True, "hash": "x"}) == "accepted"
    assert classify(400, {"accepted": False,
                          "error": "not connected to network — entry rejected to prevent local fork"}) == "retry"
    assert classify(503, "down") == "retry"
    assert classify(400, {"accepted": False, "error": "signature invalid"}) == "rejected"


def test_spool_keeps_commits_until_node_has_peers(tmp_path):
    sp = Spool(tmp_path)
    sp.add("/api/sensor/commit", {"sensor_id": "a"})
    sp.add("/api/sensor/commit", {"sensor_id": "b"})
    no_peers = (400, {"accepted": False, "error": "not connected to network"})
    c = sp.flush(FakeClient([no_peers, OSError("refused")]))
    assert c["retry"] == 2 and len(Spool(tmp_path)) == 2  # survived a restart
    c = sp.flush(FakeClient([(200, {"accepted": True}), (400, {"error": "signature invalid"})]))
    assert c == {"accepted": 1, "retry": 0, "rejected": 1}
    assert len(Spool(tmp_path)) == 0
    assert (tmp_path / "rejected.jsonl").read_text().count("\n") == 1


# ── signer ───────────────────────────────────────────────────────────────

def test_keygen_refuses_to_overwrite(tmp_path):
    s = Signer.generate(tmp_path / "k")
    assert Signer.from_file(tmp_path / "k").public_key_hex == s.public_key_hex
    with pytest.raises(FileExistsError):
        Signer.generate(tmp_path / "k")


def test_held_commits_are_released_on_enrollment(tmp_path):
    sp = Spool(tmp_path)
    sp.hold("/api/sensor/commit", {"sensor_id": "josh/a"})
    sp.hold("/api/sensor/commit", {"sensor_id": "josh/b"})
    assert len(sp) == 0 and len(sp.held()) == 2
    assert sp.release("josh/a") == 1
    assert len(Spool(tmp_path)) == 1 and [h["body"]["sensor_id"] for h in sp.held()] == ["josh/b"]
