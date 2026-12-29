# Meshtastic bridge check — 2026-12-29

Read-only live checks on Grouchly and Nebra, following the 2026-12-13 handoff.

- Grouchly's `devbridge-mesh1` presence timer is active. The service exits 75 because USB serial `10:BD:A3:5A:C7:E4` is absent. The only Espressif device currently enumerated has serial `10:BD:A3:5C:39:E0`; it is not the requested board.
- `devbridge-mesh3` also has an active presence timer, but exits 75 because `10:BD:A3:5A:A2:CC` is absent. Neither requested board is currently present in `/dev/serial/by-id`; no `/dev/ttyACM2` exists. Ports 4403 and 4405 refused local TCP connections.
- `192.168.68.72:14403` accepts TCP on Grouchly. Its socat listener forwards to `127.0.0.1:4403`, which refuses connections, so a TCP handshake on 14403 does not establish radio connectivity. This check did not establish reachability from Nebra.
- Nebra `192.168.68.75` responds to ping and noninteractive SSH. Its system `hone-ingester` service is active; its current command line has only a local serial mesh host, and its unit has a `70-drop-grouchly-sources.conf` drop-in. Radio restoration alone therefore does not establish that this ingester will consume the Grouchly bridge. No ingester configuration was changed.

Both boards need locating and reconnecting with working USB cables before their bridges can serve them. Afterward, verify their actual identities, bridge health and reachability from Nebra, and reconcile Nebra's mesh source configuration before claiming the requested board log. The `/api/entry/<hash>` question remains uninvestigated.
