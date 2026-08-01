# Encrypted Delivery Envelope V1

Status: pure versioned schema, default OFF. It performs no encryption, key
generation, key storage, ledger writes, or activation.

The envelope fixes suite V1 to X25519 + HKDF-SHA256 + XChaCha20-Poly1305 and binds
sender/recipient accounts and key versions, ephemeral public key, public nonce,
ciphertext SHA-256 and CID, creation/expiry epochs, and associated data. Associated
data binds chain ID, protocol, object ID, action, and the envelope replay ID, so a
Freeport delivery cannot be replayed as Wiiv or on another chain/object/action.

Canonical bytes are manual, length-prefixed, insertion ordered, and protected by
a golden format test. The replay ID hashes the complete envelope. No private key,
seed, mnemonic, password, or generated key appears in code or tests; tests use
fixed public byte arrays only.

Rotation creates a new monotonically named key version; envelopes continue to
reference the exact version used. Revocation rejects envelopes created at or after
its effective epoch. Rotation, revocation, expiry, CID deletion, and chain policy
cannot retract ciphertext already copied or plaintext already received/decrypted.

Unresolved policy: suite expansion and deprecation, key-version registry authority,
revocation delay/finality, nonce uniqueness enforcement, CID codecs, maximum
ciphertext size, expiry defaults, forward-secrecy expectations, sender
authentication, multi-recipient envelopes, recovery, and metadata privacy.

Tests cover golden canonical bytes, all-field mutation, chain/protocol/object/action
cross-domain replay, replay detection, expiry, rotation/revocation epochs, wrong
key-version records, and malformed public fields. Nothing authorizes live use.
