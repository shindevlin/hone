# HoneSens

HoneSens (formerly called Verasens) is the name for all of Hone's device and sensor data work: devices registered on the HONE chain, readings they sign, rewards for that data, and the services that make it searchable.

This folder holds docs and a helper script only. The chain side lives in `rust/hone-node` (entry types such as `SensorRegister`, `SensorKeyRegister`, `SensorReading`, `SensorDataCommit` and `SensorDataPurchase`).

## Where things stand (4 Dec 2026)

- **On the live chain:** sensors register and enroll a device key; devices sign every reading and batch commit; owners earn from the sensor pool each epoch; 7 sensors on nebra record GPS, SDR, LoRa and mesh readings through the device recorder.
- **Aggregation service:** `rust/honesens` on branch `ash/verasens-aggregation-1204` (not merged yet). It groups readings by sensor class, place and time window, answers queries under `/api/honesens`, and keeps its index on disk across restarts (`HONESENS_STATE_PATH`). 31 tests (`cargo test -p honesens`).
- **Not built yet:** shared storage of batch bodies, encrypted readings (`SensorAccessGrant`), a working GNSS correction feed, and the protocol accounts `honesens` and `honesens-registry` (prepared, waiting on Josh's signature).

What runs today: [docs/HONESENS_PROTOCOL.md](../docs/HONESENS_PROTOCOL.md). Design and open proposals: [docs/HONESENS_PROTOCOL_WHITEPAPER.md](../docs/HONESENS_PROTOCOL_WHITEPAPER.md).

`monitor-sensor-pipeline.py` is an older helper that watches a node for sensor commits and rewards. Its notes on how to sign predate the current signing rules (key order and chain id); use the node's own tests in `rust/hone-node/src/tx.rs` as the reference.
