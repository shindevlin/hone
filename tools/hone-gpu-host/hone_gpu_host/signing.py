"""Canonical entry signing for the HONE runtime API.

The node signs nothing for the caller: `RuntimeJobEnqueue`, `RuntimeClaim` and
`RuntimeAttest` are rejected unless the *host* signs them (see
`rust/hone-node/src/tx.rs`, `check_signature`). The bytes it verifies are
`canonical_signing_message(entry, chain_id)`, which for the runtime entries is

    {"chain_id": "<chain id>", "entry": "<compact JSON of the whole entry>"}

with the entry serialised by serde exactly as `LedgerEntry` is declared (field
order fixed, `Option` fields present as `null`). This module reproduces that
byte-for-byte in Python; `rust/hone-node/src/tx.rs::runtime_entry_signing_vector_pinned_for_the_gpu_host`
and `tests/test_signing.py` pin the same vector from both sides, so a drift in
either implementation fails a test instead of failing in production.
"""

from __future__ import annotations

import json
from typing import Any

CHAIN_ID_FIELD = "chain_id"
ENTRY_FIELD = "entry"


def compact_json(value: Any) -> str:
    """serde_json's compact form: no spaces, UTF-8 kept as-is."""
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def entry_signing_message(entry: dict, chain_id: str) -> str:
    """The exact string an ed25519 signature must cover for `entry`."""
    return compact_json({CHAIN_ID_FIELD: chain_id, ENTRY_FIELD: compact_json(entry)})


class Signer:
    """ed25519 key for one host account. Uses `cryptography`, else PyNaCl."""

    def __init__(self, seed: bytes):
        if len(seed) != 32:
            raise ValueError(f"ed25519 seed must be 32 bytes, got {len(seed)}")
        self._seed = seed
        self._impl = self._load_impl()

    def _load_impl(self):
        try:
            from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
            from cryptography.hazmat.primitives import serialization

            key = Ed25519PrivateKey.from_private_bytes(self._seed)
            raw_pub = key.public_key().public_bytes(
                serialization.Encoding.Raw, serialization.PublicFormat.Raw
            )

            class _Impl:
                @staticmethod
                def sign(msg: bytes) -> bytes:
                    return key.sign(msg)

                pubkey = raw_pub

            return _Impl
        except ImportError:
            pass
        try:
            import nacl.signing

            key = nacl.signing.SigningKey(self._seed)

            class _Impl:
                @staticmethod
                def sign(msg: bytes) -> bytes:
                    return key.sign(msg).signature

                pubkey = bytes(key.verify_key)

            return _Impl
        except ImportError as exc:  # pragma: no cover - environment issue
            raise RuntimeError(
                "no ed25519 library: install one with "
                "`pip install cryptography` (or pynacl)"
            ) from exc

    @classmethod
    def from_hex(cls, seed_hex: str) -> "Signer":
        return cls(bytes.fromhex(seed_hex.strip()))

    @classmethod
    def from_key_file(cls, path) -> "Signer":
        text = open(path, "r", encoding="utf-8").read().strip()
        if text.startswith("{"):  # tolerate {"seed": "..."} files
            text = json.loads(text)["seed"]
        return cls.from_hex(text)

    @property
    def pubkey_hex(self) -> str:
        return self._impl.pubkey.hex()

    def sign_entry(self, entry: dict, chain_id: str) -> str:
        return self.sign(entry_signing_message(entry, chain_id))

    def sign(self, message: str) -> str:
        return self._impl.sign(message.encode("utf-8")).hex()
