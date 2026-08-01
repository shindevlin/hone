# AgentSession canonical server key v1

## Fault

`AgentSessionOpen` previously copied `node:server_pubkey` from each replica's
local startup state into consensus state. Two honest replicas applying the same
entry could therefore persist different session bytes.

## Dormant correction

The entry may now carry `server_pubkey`. When present it is validated as a
32-byte hexadecimal public key, included in the client's canonical signature,
and used by every replica instead of local startup state.

Activation is controlled by the absent-by-default chain parameter
`agent_session_canonical_key_epoch`. At and after that epoch, entries without a
carried key are rejected by both transaction validation and direct application.
Before activation, an entry without the optional field retains its exact legacy
serialization and signing bytes and may still use local state.

## Gate requirements

- Schedule the activation only through the approved typed 2-of-3 process.
- Exercise legacy-before, overlap, and required-after cases on the gate.
- Confirm all clients include and sign the serving node's advertised public key.
- Do not relabel or rewrite historical sessions.

This branch is a proposal. It has not been installed, deployed, or activated.
