"""Chain wire formats: canonical signing messages, request bodies, mesh packets.

The canonical messages must match `canonical_signing_message()` in
rust/hone-node/src/tx.rs byte for byte: chain_id first, then the fields in the
order they are written in the json! macro (the node is built with serde_json
preserve_order), compact separators. Same strings as SensorWire in
clients/hone-android-native (SensorCommitClient.kt).
"""

from __future__ import annotations

import base64
import binascii
import hashlib
import json
from dataclasses import dataclass
from typing import Any, Dict, Optional


def _dumps(obj: Any) -> str:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=False)


def _canonical(pairs: list) -> str:
    # dict keeps insertion order, which is the order the node signs.
    return _dumps(dict(pairs))


def sensor_data_commit_message(chain_id: str, sensor_id: str, owner: str, batch_hash: str,
                               reading_count: int, sensor_type: str) -> str:
    return _canonical([
        ("chain_id", chain_id), ("type", "SENSOR_DATA_COMMIT"),
        ("sensor_id", sensor_id), ("owner", owner), ("batch_hash", batch_hash),
        ("reading_count", int(reading_count)), ("sensor_type", sensor_type),
        ("signed_by", owner),
    ])


def sensor_register_message(chain_id: str, sensor_id: str, owner: str, sensor_type: str,
                            location: Optional[str] = None) -> str:
    return _canonical([
        ("chain_id", chain_id), ("type", "SENSOR_REGISTER"),
        ("sensor_id", sensor_id), ("owner", owner), ("sensor_type", sensor_type),
        ("location", location), ("signed_by", owner),
    ])


def sensor_key_register_message(chain_id: str, sensor_id: str, owner: str,
                                device_pubkey: str) -> str:
    return _canonical([
        ("chain_id", chain_id), ("type", "SENSOR_KEY_REGISTER"),
        ("sensor_id", sensor_id), ("owner", owner), ("device_pubkey", device_pubkey),
        ("signed_by", owner),
    ])


def commit_body(sensor_id: str, owner: str, batch_hash: str, reading_count: int,
                sensor_type: str, signature: str, value: Optional[float] = None,
                gateway_account: Optional[str] = None) -> Dict[str, Any]:
    body: Dict[str, Any] = {
        "sensor_id": sensor_id, "owner": owner, "batch_hash": batch_hash,
        "reading_count": int(reading_count), "sensor_type": sensor_type,
    }
    if value is not None:
        body["value"] = float(value)
    if gateway_account:
        body["gateway_account"] = gateway_account
    body["signature"] = signature
    return body


def register_body(sensor_id: str, owner: str, sensor_type: str, signature: str,
                  location: Optional[str] = None,
                  metadata: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    return {"sensor_id": sensor_id, "owner": owner, "sensor_type": sensor_type,
            "location": location, "metadata": metadata, "signature": signature}


def key_register_body(sensor_id: str, owner: str, device_pubkey: str,
                      signature: str) -> Dict[str, Any]:
    return {"sensor_id": sensor_id, "owner": owner, "device_pubkey": device_pubkey,
            "signature": signature}


def batch_hash(batch: Dict[str, Any]) -> str:
    """SHA-256 hex of the batch JSON kept off-chain (sorted keys, compact)."""
    raw = json.dumps(batch, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(raw).hexdigest()


# ── Signed mesh packets ──────────────────────────────────────────────────────
#
# A radio (future Hone firmware, a phone, a Flipper behind a phone) that holds
# an enrolled device key sends one Meshtastic text message on the hone channel:
#
#   {"h":1,"s":"josh/flipper-subghz","o":"josh","b":"<hash>","n":3,"t":"sampled",
#    "v":-92.5,"g":"<sig>"}
#
# b = batch hash (64 hex chars, or 43/44 chars base64/base64url of the 32 bytes)
# g = Ed25519 signature over sensor_data_commit_message (128 hex or 86/88 base64)
# v = optional representative value.
#
# The device signs; the bridge only relays and names itself gateway_account, so
# a bridge can never forge or alter a reading. Meshtastic text payloads top out
# near 228 bytes, so keep sensor ids short and use base64.

MESH_VERSION = 1


class PacketError(ValueError):
    pass


def _bytes_field(value: Any, size: int, name: str) -> str:
    if not isinstance(value, str) or not value:
        raise PacketError(f"{name} missing")
    v = value.strip()
    if len(v) == size * 2:
        try:
            return binascii.unhexlify(v).hex()
        except binascii.Error:
            pass
    try:
        padded = v + "=" * (-len(v) % 4)
        raw = base64.b64decode(padded.replace("-", "+").replace("_", "/"), validate=True)
    except (binascii.Error, ValueError):
        raise PacketError(f"{name} is neither hex nor base64")
    if len(raw) != size:
        raise PacketError(f"{name} must be {size} bytes, got {len(raw)}")
    return raw.hex()


@dataclass
class SignedReading:
    sensor_id: str
    owner: str
    batch_hash: str
    reading_count: int
    sensor_type: str
    signature: str
    value: Optional[float] = None


def parse_mesh_packet(text: str) -> Optional[SignedReading]:
    """Return a SignedReading for a HONE packet, None for ordinary chat.

    Raises PacketError for a packet that claims to be HONE but is malformed.
    """
    t = (text or "").strip()
    if not t.startswith("{") or '"h"' not in t:
        return None
    try:
        pkt = json.loads(t)
    except ValueError:
        return None
    if not isinstance(pkt, dict) or "h" not in pkt:
        return None
    if pkt.get("h") != MESH_VERSION:
        raise PacketError(f"unsupported HONE packet version {pkt.get('h')!r}")
    sid, owner = pkt.get("s"), pkt.get("o")
    if not isinstance(sid, str) or not sid or not isinstance(owner, str) or not owner:
        raise PacketError("sensor id and owner are required")
    n = pkt.get("n", 1)
    if not isinstance(n, int) or isinstance(n, bool) or n < 1:
        raise PacketError("reading count must be a positive integer")
    st = pkt.get("t", "sampled")
    if not isinstance(st, str) or not st:
        raise PacketError("sensor type must be a string")
    value = pkt.get("v")
    if value is not None and (isinstance(value, bool) or not isinstance(value, (int, float))):
        raise PacketError("value must be a number")
    return SignedReading(
        sensor_id=sid, owner=owner,
        batch_hash=_bytes_field(pkt.get("b"), 32, "batch hash"),
        reading_count=n, sensor_type=st,
        signature=_bytes_field(pkt.get("g"), 64, "signature"),
        value=None if value is None else float(value),
    )


def encode_mesh_packet(r: SignedReading) -> str:
    """Compact form a device sends (base64url without padding)."""
    def b64(h: str) -> str:
        return base64.urlsafe_b64encode(bytes.fromhex(h)).decode().rstrip("=")
    pkt: Dict[str, Any] = {"h": MESH_VERSION, "s": r.sensor_id, "o": r.owner,
                           "b": b64(r.batch_hash), "n": r.reading_count, "t": r.sensor_type}
    if r.value is not None:
        pkt["v"] = r.value
    pkt["g"] = b64(r.signature)
    return _dumps(pkt)
