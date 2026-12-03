# Put your Meshtastic radios on Hone

This is for anyone with stock Meshtastic radios and a Raspberry Pi who wants what their
radios hear recorded on the Hone chain, under their own Hone account. It takes about
15 minutes. You keep your own keys: nobody else, the Hone team included, ever sees them.

## What you need

- A Raspberry Pi (3, 4, 5 or Zero 2 W) with Raspberry Pi OS, connected to the internet.
- One or more radios running ordinary Meshtastic firmware. Nothing to reflash.
- A USB data cable for each radio you plug into the Pi (some cables only charge).
- A computer or phone with a current browser, for the signing page.

## 1. Connect your radio to the Pi

Pick one of these for each radio:

- **USB (simplest).** Plug the radio into the Pi.
- **WiFi.** Radios with WiFi (ESP32 boards such as the ThinkNode M5, Heltec, T-Beam) can
  join your home network. In the Meshtastic app: Settings, Network, turn on WiFi, enter
  your network, then note the radio's IP address.
- **Just let it mesh.** A radio that stays on a roof or a pole doesn't need to be connected
  at all. The radio plugged into the Pi hears it, and you can enroll its battery and position
  readings too (see "More radios" below).

### Elecrow ThinkNode M5 and M6

| | ThinkNode M5 | ThinkNode M6 |
|---|---|---|
| Chip | ESP32-S3, LoRa SX1262 | nRF52840, LoRa SX1262 |
| Connect by | USB-C or WiFi | USB-C (under the cover on the bottom) or Bluetooth |
| GPS | yes | yes (L76K) |
| Good for | the radio next to the Pi | outdoors on solar |

A good setup: the **M5 plugged into the Pi** (or on WiFi), and the **M6 outside** on its
solar panel. The M5 hears everything the M6 relays. Make sure both use the same region and
the same primary channel settings in the Meshtastic app, or they won't hear each other.

## 2. Install the Hone recorder (one command)

On the Pi, open a terminal and run (use your own account name; a new name is fine):

    curl -fsSL https://honemesh.net/install-node.sh | bash -s -- --owner yourname

For a radio on WiFi, add `--tcp` and its IP address:

    curl -fsSL https://honemesh.net/install-node.sh | bash -s -- --owner yourname --tcp 192.168.1.50

The installer sets everything up, starts the recorder (it keeps running after a reboot)
and ends with a long **request code** starting `HONE-JOIN-REQ`. Copy all of it.

It starts recording right away. Until you finish step 4, readings wait on the Pi. Nothing
is lost.

## 3. Sign on the join page

Open **https://honemesh.net/join-node** (there is also a copy on the Pi at `~/hone-join.html`).
The page works offline and sends nothing anywhere.

1. Paste the request code and press **Read it**. Check that the account name and radios
   are right.
2. **New account:** press **Make my keys and save the file**. A file named
   `hone-yourname-keys.json` downloads. **Keep it safe and private.** It is the only proof
   that the account is yours, and nobody can recover it for you. Tick the box, then **Sign**.

   **Existing Hone account:** paste your posting private key (64 characters, from your Hone
   wallet backup) and press **Sign**.
3. Copy the `HONE-JOIN-SIGS` code the page gives you. It only holds signatures, so it is safe
   to copy around.

## 4. Finish on the Pi

    hone-join finish

Paste the `HONE-JOIN-SIGS` code when it asks and press Enter. It checks every signature,
creates your account if it is new, and enrolls each radio. Each step waits for the chain
to confirm it (the chain seals every 30 seconds), so this takes a minute or two. The
readings that waited on the Pi then go to the chain.

That's it. To watch it work: `journalctl -u hone-meshtastic -f`

## What gets recorded

Everything your radios hear, every 5 minutes, including quiet periods: packets from every
node in range (other people's too, as they were broadcast on the mesh), node lists,
battery and sensor readings. The full readings stay on your Pi in `~/.hone-meshtastic/batches/`.
Only a fingerprint (hash) of each batch, the number of readings and an average value go
on the chain, signed by your Pi's own key. Positions are never put on the chain as
coordinates.

The recorder never changes your radios' settings and never transmits.

## More radios

- Another radio plugged in later: run `hone-join request`, sign the new code on the join
  page, then `hone-join finish`.
- A radio of yours out on the mesh (like an M6 on the roof): find its node id in the
  Meshtastic app (it looks like `!1a2b3c4d`), then
  `hone-join request --also '!1a2b3c4d'` (adds its battery and position readings), sign, finish.
- Bluetooth (beta), for a radio with no WiFi and no cable: pair it once with `bluetoothctl`
  (radios without a screen use PIN 123456), then reinstall with `--ble <its address>`.

## If something goes wrong

- **"No radio answered":** use a data cable, try another USB port, or check the WiFi address.
  Close the Meshtastic app or any other program connected to the radio: only one program
  can talk to a radio at a time.
- **"not sealed within ...":** the chain was busy. Run `hone-join finish` again with the
  same code; it picks up where it stopped.
- **Status:** `~/.hone-meshtastic/venv/bin/hone-meshtastic status` shows your enrolled
  sensors and anything waiting.
- **Remove it:** `sudo systemctl disable --now hone-meshtastic`, then delete
  `~/.hone-meshtastic` (keep a copy of `bridge.key` if you might come back).

Questions: hello@honemesh.net

## Recording other programs on the Pi (hooks)

The installer also looks for programs it can record, like gpsd, rnsd (Reticulum), an
RTL-SDR on rtl_tcp, an ADS-B feeder or Home Assistant, and asks you about each one.
Say yes and it becomes its own sensor on your account (`hone-join request` adds it).
`hone-hooks list` shows what is recorded and `hone-hooks off <id>` stops it at once.
Chat programs give counts and signal data only, never the words, unless you allow it.
