# HONE Max dev kit

Bench setup and test scripts for the HONE Max dev kit, built from off-the-shelf boards
(spec: `hone-max-product-spec-2026-11-19.md`; parts: the "HONE Max dev kit order list" Sheet;
tests: `hone-max-bench-test-plan-2026-11-20.md`).

## The kit

| Part | Role on the Max |
|---|---|
| Radxa ROCK 4D (RK3576, 8 GB) | Main computer: HONE OS, hone-node, hone-relay, Perch on the NPU, decoders |
| ESP32-C6-DevKitC-1 | Always-on co-processor (2.4 GHz Wi-Fi, BLE, Thread) |
| Waveshare SX1262 LoRaWAN/GNSS HAT (SPI), x2 | LoRa / Meshtastic / HONE mesh |
| CC1101 module, x2 | Sub-GHz |
| RTL-SDR Blog V4 | Low-band SDR (rtl_433, ADS-B, AIS) |
| ADALM-PLUTO | Wideband SDR baseline over USB 2 (phase 2: a USB 3 AD9364 board) |
| Waveshare BG95-M3 Zero + SIM | LTE-M uplink |
| u-blox ZED-F9P board + multi-band antenna | GNSS, OSNMA, location checks |
| SE050 dev kit | Identity key, boot states |
| ST25R3916, 125 kHz reader, I2S mics, BME688, LSM6DSOX, LTR390 | NFC, LF RFID, audio, environment, motion, light |
| Inline USB-C power meter with logging | Every power number in the plan |

## Setup

On a fresh Radxa Debian image on the ROCK 4D:

```sh
sudo ./setup.sh            # packages, groups, udev rules
sudo ./setup.sh --build    # also builds the RTL-SDR Blog V4 driver, readsb and AIS-catcher from source
```

`setup.sh` is idempotent. It never touches keys, accounts or the chain.

## Bench tests

Scripts are in `bench/`. Each writes a JSON result to `results/` with the git commit,
kernel and board. Power figures come from the USB-C meter's log: export it as CSV with
`time,watts` (epoch seconds or ISO time) and pass it with `--meter-log`.

| Test | Script | Notes |
|---|---|---|
| B1 suspend power and wake time | `bench/b1_suspend.sh` | Needs a working suspend-to-RAM on the image |
| B2 Move-mode average | manual for now | Needs the Move-mode scheduler in HONE OS; use `bench/power_avg.py` on the meter log |
| B3 full-mode power and heat | `bench/b3_full_load.sh` | Logs thermal zones and CPU frequency for throttling |
| B4 Perch on the NPU | manual | RKNN conversion of Perch v2 is its own task |
| B5 speech gate | manual | Runs on a PC first with the clip set |
| B6 always-on C6 | manual | C6 firmware is its own task |
| B7 SDR decoders | `bench/b7_decoders.sh` | Time-shares the RTL-SDR between rtl_433, readsb and AIS-catcher |
| B8 wideband over USB 2 | `bench/b8_pluto_rate.sh` | Highest drop-free rate from the PlutoSDR |
| B9 wideband over USB 3 | phase 2 | Same method as B8 on the USB 3 board |
| B10 LoRa light-client sync | manual | Needs the checkpoint format from hone-node |
| B11 hone-relay throughput | manual | Needs hone-relay on the board |
| B12 LTE data per day | `bench/b12_lte_bytes.sh` | Counts bytes on the modem's interface |
| B13 GNSS | `bench/b13_gnss.sh` | Fix time and position spread via gpsd; OSNMA status is read in u-center for now |
| B14 secure element | manual | SE050 middleware |
| B15 module ID chips | manual | EEPROM format is set by the module connector spec |

Results go to Forgejo with this branch, never to the chain.
