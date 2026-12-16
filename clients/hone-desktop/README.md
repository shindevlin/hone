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

It is installed **switched off**. `hone-node` started under a username makes a new wallet and signs as that account, so
it may only start once the owner has approved the computer. If a wallet, chain data or a running node is already there,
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

## Stubbed: linking to a username

`link_code` in `src-tauri/src/main.rs` always answers "not yet". What the node needs:

1. **Run as a device of an account.** Today only the Android node can seal as `account@devicekey`
   (`rust/hone-android/src/node.rs`). `hone-node` needs the same, with a key of its own that it makes at first start, and
   it must refuse to run under a username until that key is approved.
2. **Ask:** a route that takes the username, the device's public key, its role and a signature by that key, and gives back
   a short one-time code that expires in minutes, with a limit on tries.
3. **Approve:** the phone app shows the code and the device, and the owner signs the approval there (`DEVICE_KEY_REGISTER`
   exists and is signed by the owner; check that it covers clock and storage work, and how an approval is taken back).
4. **Answer:** a route the app can ask "is this key approved?". On yes, the app switches the service on.

## License

UFL 3.8, Operational Scope: Decentralized, the same as hone. The app shows it at first start and installs nothing before it is
accepted.
