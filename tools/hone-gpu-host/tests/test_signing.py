"""The host's signatures must be byte-identical to the node's.

These two vectors are pinned on the Rust side too, in
`rust/hone-node/src/tx.rs::runtime_entry_signing_vector_pinned_for_the_gpu_host`,
with the same seed (32 x 0x07) and the same entry field order. A change to the
canonical form on either side fails one of the two tests.
"""

import pytest

from hone_gpu_host.signing import Signer, entry_signing_message

SEED = bytes([7] * 32)

CLAIM_ENTRY = {
    "type": "RUNTIME_CLAIM",
    "lease_id": "lease-1",
    "runtime_id": "rt-1",
    "job_id": "job-1",
    "host_id": "host-a",
    "expires_epoch": 16,
    "epoch": 12,
    "signed_by": "host-a",
}
CLAIM_MESSAGE = (
    '{"chain_id":"hone-testnet","entry":"{\\"type\\":\\"RUNTIME_CLAIM\\",'
    '\\"lease_id\\":\\"lease-1\\",\\"runtime_id\\":\\"rt-1\\",\\"job_id\\":\\"job-1\\",'
    '\\"host_id\\":\\"host-a\\",\\"expires_epoch\\":16,\\"epoch\\":12,'
    '\\"signed_by\\":\\"host-a\\"}"}'
)
CLAIM_SIGNATURE = (
    "02830fef27a313e78b5af6ec39c477939eec57f9b66b32c7154ef70a9261cd9e"
    "ea759077a21f07fa98453e0aa21cbd308f6c5639c2ec110815c4acb7e2f6660d"
)

ATTEST_ENTRY = {
    "type": "RUNTIME_ATTEST",
    "attestation_id": "att-1",
    "runtime_id": "rt-1",
    "job_id": "job-1",
    "host_id": "host-a",
    "output_commitment": "sha256:out",
    "runtime_sha": "sha256:rt",
    "epoch": 18,
    "signed_by": "host-a",
}
ATTEST_MESSAGE = (
    '{"chain_id":"hone-testnet","entry":"{\\"type\\":\\"RUNTIME_ATTEST\\",'
    '\\"attestation_id\\":\\"att-1\\",\\"runtime_id\\":\\"rt-1\\",'
    '\\"job_id\\":\\"job-1\\",\\"host_id\\":\\"host-a\\",'
    '\\"output_commitment\\":\\"sha256:out\\",\\"runtime_sha\\":\\"sha256:rt\\",'
    '\\"epoch\\":18,\\"signed_by\\":\\"host-a\\"}"}'
)
ATTEST_SIGNATURE = (
    "1d6a3398fdc801e0e6ae58e8f9f13e51874088b038e5835d6b28cf52e0f15b7c"
    "73ec48aeecdb8943cd82b811cfb2145ccc55ed05d395d5b84466d8cf8a829a0a"
)


def test_claim_message_and_signature_match_the_node():
    signer = Signer(SEED)
    assert signer.pubkey_hex == "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
    assert entry_signing_message(CLAIM_ENTRY, "hone-testnet") == CLAIM_MESSAGE
    assert signer.sign(CLAIM_MESSAGE) == CLAIM_SIGNATURE


def test_attest_message_and_signature_match_the_node():
    signer = Signer(SEED)
    assert entry_signing_message(ATTEST_ENTRY, "hone-testnet") == ATTEST_MESSAGE
    assert signer.sign(ATTEST_MESSAGE) == ATTEST_SIGNATURE


def test_chain_id_is_bound_into_the_signature():
    signer = Signer(SEED)
    other = entry_signing_message(CLAIM_ENTRY, "hone")
    assert other != CLAIM_MESSAGE
    assert signer.sign(other) != CLAIM_SIGNATURE


def test_key_file_round_trip(tmp_path):
    path = tmp_path / "host.key"
    path.write_text(SEED.hex() + "\n", encoding="utf-8")
    assert Signer.from_key_file(path).pubkey_hex == Signer(SEED).pubkey_hex


@pytest.mark.parametrize("bad", [b"", b"short", bytes(33)])
def test_bad_seed_length_is_rejected(bad):
    with pytest.raises(ValueError):
        Signer(bad)
