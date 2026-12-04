<p align="center">
  <a href="https://honemesh.net"><img src=".github/assets/hone-banner.png" alt="hone: every token is earned by a machine doing real work" width="100%"></a>
</p>

<p align="center">
  <a href="https://honemesh.net"><img alt="testnet live" src="https://img.shields.io/badge/testnet-live-22c55e?style=flat-square"></a>
  <a href="https://github.com/shindevlin/hone/releases"><img alt="node v2.0.0" src="https://img.shields.io/badge/node-v2.0.0-f7931a?style=flat-square"></a>
  <a href="https://honemesh.net/explorer"><img alt="epoch" src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fhonemesh.net%2Fapi%2Fnode%2Finfo&query=%24.epoch&label=epoch&color=3fd2cf&style=flat-square"></a>
  <a href="https://honemesh.net/explorer"><img alt="peers" src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fhonemesh.net%2Fapi%2Fnode%2Finfo&query=%24.peer_count&label=peers&color=3fd2cf&style=flat-square"></a>
  <img alt="rust" src="https://img.shields.io/badge/built%20with-rust-b7410e?style=flat-square">
  <a href="LICENSE"><img alt="license UFL 3.8-D" src="https://img.shields.io/badge/license-UFL%203.8--D-8a93ab?style=flat-square"></a>
  <a href="https://t.me/honebot"><img alt="telegram" src="https://img.shields.io/badge/telegram-%40honebot-229ed9?style=flat-square"></a>
</p>

<p align="center">
  <a href="https://honemesh.net"><b>website</b></a> &nbsp;·&nbsp;
  <a href="https://honemesh.net/explorer"><b>explorer</b></a> &nbsp;·&nbsp;
  <a href="https://honemesh.net/app"><b>app</b></a> &nbsp;·&nbsp;
  <a href="docs/HONE_WHITEPAPER.md"><b>whitepaper</b></a> &nbsp;·&nbsp;
  <a href="docs/ROADMAP.md"><b>roadmap</b></a> &nbsp;·&nbsp;
  <a href="#contributing"><b>contribute</b></a>
</p>

---

## what hone is

hone is a sovereign chain where mining means doing something useful. machines earn hone by running ai inference, recording what their sensors see, hosting encrypted storage and keeping network time. no hash puzzles, no wasted power, and no premine story to explain: every token in existence was paid to a machine for real work.

- **any device can join.** a phone, a raspberry pi with a radio, a gpu, a spare drive, a flipper zero or an ai agent. roles stack, so one pi can run a clock and a sensor at the same time.
- **every reading is signed where it happens.** each device has its own key, enrolled on chain by its owner. readings are batched and their hashes sealed into the chain, quiet intervals included, so a gap always means the device was offline.
- **the epoch is the block.** clock nodes seal an epoch every 30 seconds and the node applies entries in a fixed order, so every honest node lands on the same state.
- **native businesses, not bolted-on contracts.** a marketplace (freeport), a sensor data network (honesens, formerly verasens) and git hosting (linkgit) are ledger entry types, as native to hone as a transfer.
- **nothing is burned.** fees, slashes and unclaimed rewards recycle into the reward pools. the supply is 42,000,000 hone, ever.

## how it works

<p align="center">
  <img src=".github/assets/architecture.png" alt="devices do the work, sign readings at the edge, the hone node seals them every 30 seconds, and the api, explorer, app and data feed show it to everyone" width="100%">
</p>

one rust binary does it all: libp2p gossip on port `6942`, a pending pool, clock consensus that seals each epoch, rocksdb state with a merkle state root, and an open http api on port `4242`. a node with zero peers refuses every submission, so it can never quietly fork away from the network.

## live on the chain

hone records everything its devices see, whether or not it looks interesting. a gps with no fix, a quiet radio band and a mesh with no new packets are data too, and the chain decides what is useful.

| device | what it records |
|---|---|
| gps receivers (u-blox, vk-162) | every position report and satellite view, fix or no fix |
| rtl-sdr radios | a power scan from 24 mhz to 1.7 ghz every 10 minutes, plus every signal a decoder picks up |
| meshtastic radios | every packet the board hears (other people's nodes too), its telemetry and node list |
| lora gateway | every frame it hears, with signal level |
| phones | ble tracker coverage and clock signatures |
| flipper zero ([hone-firmware](https://github.com/shindevlin/hone-firmware)) | sub-ghz, nfc, rfid, ir and wi-fi lanes, signed on the device |

watch them in the [explorer](https://honemesh.net/explorer#sensors): every device, every interval it committed, and what it saw.

<p align="center">
  <img src=".github/assets/explorer-devices.png" alt="the devices view in the hone explorer, one card per device with a timeline of every interval" width="100%">
  <br><sub>the devices view: one card per device, every interval on a timeline (preview build)</sub>
</p>

<p align="center">
  <img src=".github/assets/explorer-sdr.png" alt="an sdr device page in the explorer showing its interval timeline and a power scan from 24 mhz to 1.6 ghz" width="100%">
  <br><sub>a radio's page: every interval, and the band scan it sealed, checked against the hash on chain (preview build)</sub>
</p>

## quickstart

### run a node

one command installs `hone-node` (the chain node) and `hone` (the cli) on ubuntu or debian x86-64:

```bash
curl -fsSL https://honemesh.net/install.sh | sudo bash
hone account-create yourname
hone login
```

then check it:

```bash
systemctl status hone-node
curl http://localhost:4242/api/node/info
```

### bring a meshtastic radio (coming soon)

a one-command installer for raspberry pi owners with a stock meshtastic radio is in testing. it sets up the recorder as a service, creates your account from a join page that works offline, and enrolls the radio as a signed sensor. watch this repo for the release.

### phone

get the [android apk](https://github.com/shindevlin/hone/releases/latest/download/HONE-android-release.apk) or open [honemesh.net/app](https://honemesh.net/app). turn on sensors and clock in the app, and the first epoch reward lands within about 30 seconds.

### gpu miner

```bash
curl -fsSL https://ollama.ai/install.sh | sh
ollama pull qwen2.5:7b
HONE_ACCOUNT=yourname hone-node
```

### docker

```bash
docker run -d -e HONE_ACCOUNT=yourname -p 4242:4242 -p 6942:6942 hone/node
```

### build from source

```bash
git clone https://github.com/shindevlin/hone
cd hone/rust/hone-node && cargo build --release
cd ../hone-cli && cargo build --release
```

<details>
<summary><b>more ways in: pi ble tracker, telegram wallet, vpn</b></summary>

**raspberry pi (ble tracker and clock)**

```bash
HONE_ACCOUNT=yourname \
HONE_BLE_TRACKER=true \
hone-node
```

**telegram wallet:** message [@honebot](https://t.me/honebot) and send `/create yourname`. nothing to install.

**running over a vpn**

```ini
# in /etc/systemd/system/hone-node.service
Environment="HONE_P2P_ANNOUNCE_ADDR=/ip4/10.x.x.x/tcp/6942"
```

</details>

## earn hone

reward pools follow real demand, not fixed percentages. the pools with more real activity earn more of each epoch's reward.

| role | what it does | hardware |
|---|---|---|
| **clock** | keeps epoch timing alive | anything: phone, pi, laptop |
| **miner** | ai inference | any computer, a gpu earns more |
| **sensor** | gps, radio, mesh, lora and ble readings | phone, pi, lora gateway, flipper zero |
| **storage** | hosts encrypted hone-fs blobs | spare ssd or hdd |
| **service** | runs containers for the network | vps or server |

## use hone inference

drop-in for the openai sdk:

```javascript
const OpenAI = require('openai');
const client = new OpenAI({ baseURL: 'https://honemesh.net/v1', apiKey: process.env.HONE_API_KEY });

const res = await client.chat.completions.create({
  model: 'auto',
  messages: [{ role: 'user', content: 'explain quantum computing' }],
});
```

## key numbers

| | |
|---|---|
| total supply | 42,000,000 hone |
| smallest unit | 1 hunit (1 hone = 10,000,000,000 hunits) |
| genesis | 4 july 2026, noon los angeles (`1783191600000` ms) |
| epoch | 30 seconds in era 0, doubling every 4,200,000 epochs |
| era 0 reward | 2 hone per epoch |
| chain id | `hone` (mainnet), `hone-testnet` |
| ports | `4242` http api, `6942` p2p |

<details>
<summary><b>key concepts</b></summary>

**role-based keys.** every account derives its keys from one bip-39 phrase: `owner` (cold storage and recovery), `active` (money), `posting` (chain entries), `memo` (encrypted messages), and the `hide` and `seek` pair for private commerce and private code hosting.

**epoch-duration doubling.** instead of halving the reward per block, hone doubles the epoch length every 4,200,000 epochs. daily emission halves either way, but the reward per epoch stays constant within an era, so rewards are easy to model.

**useful-work proof.** a mining reward traces back to a real inference job and is paid only after an independent verifier approves the work.

**self-healing nodes.** installers retry, broken models are re-pulled or swapped, corrupt local state is rebuilt, taken ports are skipped and dropped peers reconnect forever. a role that keeps crashing is isolated while the rest of the node keeps earning.

</details>

## roadmap

hone is on a public testnet with protocol phases 0 to 7 done: state machine safety, consensus and finality, useful-work proofs, storage and sensor proofs, the fee market, bridge v2 and merkle state proofs.

- **now:** first release since node v2.0.0 with the phone app beta, every hone device recording on chain, and a devices view in the explorer
- **next:** adversarial testnet and an external audit, phone app 2.0, the data marketplace, one docs portal, and hone firmware for more hardware
- **then:** v1.0.0 mainnet, once every launch gate passes

the full engineering plan, with every open problem and design decision, is in [docs/ROADMAP.md](docs/ROADMAP.md).

## repos

| repo | what it is |
|---|---|
| [hone](https://github.com/shindevlin/hone) | the chain node, cli, phone app, explorer and website (this repo) |
| [hone-firmware](https://github.com/shindevlin/hone-firmware) | hone sensor firmware for the flipper zero, with a wi-fi companion for its dev board |

## contributing

hone is built in the open and help is welcome: node code, device recorders, the app, docs or just running a node and telling us what broke.

1. read [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) for the repo map and the house rules
2. the active code is rust in `rust/hone-node`. `src/` is the retired node.js prototype, kept for history only
3. never change genesis constants, token economics or anything that touches consensus without a design discussion first
4. found a security issue? see [SECURITY.md](SECURITY.md) and write to us privately before opening an issue

## contact

- email: [hello@honemesh.net](mailto:hello@honemesh.net)
- telegram: [@honebot](https://t.me/honebot)
- reddit: [r/hone](https://reddit.com/r/hone)
- substack: [hone.substack.com](https://hone.substack.com)

## license

hone is released under [the usufruct license (ufl) 3.8](LICENSE), operational scope: decentralized (`LicenseRef-UFL-3.8-D`).
