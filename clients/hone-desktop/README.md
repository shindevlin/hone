# hone desktop

Your hone dashboard, and the installer for the hone miner. Tauri (Rust + plain HTML).

- **dashboard**: the same page as honemesh.net/dashboard, copied from `website/` at build time. Read only, by username.
- **this computer**: checks the hardware, suggests a role, downloads the signed `hone-node` release, checks it and
  installs it in the background. After that it only shows how the miner is doing.

The app does no mining and no sensor work, and it never makes, reads or stores a key.

## Build

Rust, plus [Tauri's system packages](https://tauri.app/start/prerequisites/). On Windows `rc.exe` (Windows SDK) must be on the path.

```bash
cd src-tauri
cargo test
cargo build --release --features custom-protocol   # the app itself
cd .. && npm install && npm run build              # installers (.msi, .dmg, .deb, .AppImage)
```

`build.rs` writes `dist/` from `src/` and `website/`. It stops the build if the website's dashboard page changed in a
way the app does not expect.

## The miner

| | what is installed | where |
|---|---|---|
| Windows | scheduled task `HONE miner`, for this user, no window | `%USERPROFILE%\.hone\miner` |
| Linux | systemd user unit `hone-miner.service` | `~/.hone/miner` |
| macOS | launch agent `net.hone.miner` | `~/.hone/miner` |

It is installed **switched off** and starts once the owner has approved the computer (below). If a wallet, chain data or a running node is already there,
the app changes nothing.

To remove it: delete the folder above and the task (`schtasks /Delete /TN "HONE miner"`), the unit file in
`~/.config/systemd/user`, or the plist in `~/Library/LaunchAgents`.

## The release it downloads

From `https://honemesh.net/downloads/`, nothing else, no redirects:

- `hone-node.json`: `{"name":"hone-node","version":"…","files":{"hone-node-windows-x86_64.exe":{"sha256":"…","size":…}}}`.
  File names are `hone-node-<windows|linux|macos>-<x86_64|aarch64>[.exe]`.
- `hone-node.json.sig`: ed25519 signature over the exact bytes of `hone-node.json`, in hex, made with the hone release key
  that `clients/hone-listener-mcp` also pins.

The files are not published yet; until then the app says so and installs nothing. Check a release with
`cargo test -- --ignored`.

## Linking to a username

The computer never gets the account's keys and never makes a wallet. `hone-node` runs as a **device of the account**
(`HONE_DEVICE_OF`, `rust/hone-node/src/device_link.rs`), the way phones already do:

1. `hone-node device-request <username>` makes a device key in `~/.hone/device.key` (once, this user only, never shown)
   and prints a request signed with it. The app sends that to `https://honemesh.net/chain/api/device/link` and shows the
   one-time code it gets back: 8 letters and numbers, good for 10 minutes, with a limit on tries.
2. In the phone app: **devices, link a computer**, type the code. The phone shows the first 16 characters of the device
   key, the same as the computer does, then the owner signs with their active key.
3. The approval is the chain's own `NODE_ROLE_STAKE`, role clock, on `username@devicekey` (at least
   `chain_param:clock_min_stake`, 5 HONE by default). **No new transaction type.** The code approves nothing; it only tells
   the phone which device is asking. The same stake can be signed on a PC in `hone-tui` or `hone-gui`.
4. The app sees the approval and switches the miner on. Its pay goes to the username, as for any device seat.
5. Taking the stake back on the phone ends it: the miner stops sealing within about a minute.

As a device the node only listens on this computer, takes no orders over its API, and publishes no entries.

**Keeping time only.** The chain accepts a device for the clock role, not for storage or ai work. Those roles are shown
but can't be picked. Allowing them is a change to the chain's rules.

honemesh.net has to run a node with these routes and pass `/chain/api/device/` on. Until then the app says so and the
miner stays off.

## License

UFL 3.8, Operational Scope: Decentralized, the same as hone. The app shows it at first start and installs nothing before it is
accepted.
