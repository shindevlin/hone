# HONE Max dev kit

Bench setup and test scripts for the HONE Max dev kit, built from off-the-shelf boards
(spec: `hone-max-product-spec-2026-11-19.md` v1.7; parts: the "HONE Max dev kit order list" Sheet;
tests: `hone-max-bench-test-plan-2026-11-20.md`).

The Max's computer is the Raspberry Pi CM5 (22 Nov). A Raspberry Pi 5 stands in for it on the
bench: same BCM2712 chip, same lack of suspend-to-RAM.

## The kit

| Part | Role on the Max | Phase |
|---|---|---|
| Raspberry Pi 5, 4 GB + Active Cooler | Main computer (CM5 stand-in): HONE OS, hone-node, hone-relay, Perch on the CPU, decoders | 1 |
| Raspberry Pi AI HAT+ (Hailo-8) | Optional accelerator on the fast lane: Perch on the Hailo | 1 |
| ESP32-C6-DevKitC-1 | Stand-in for the always-on HONE chip (the Max uses STM32WBA65) | 1 |
| Waveshare SX1262 LoRaWAN/GNSS HAT (SPI), x2 | LoRa / Meshtastic / HONE mesh | 1 |
| CC1101 module, x2 | Sub-GHz | 1 |
| Seeed Wio-WM6108 HaLow module + WM1302 Pi HAT; Morse Micro HaLowLink router | Wi-Fi HaLow, Max side and dock side, phone tunnel (bench only; production uses a non-Quectel module) | 1 |
| RTL-SDR Blog V4 | Low-band SDR (rtl_433, ADS-B, AIS) | 1 |
| u-blox ZED-F9P board + multi-band antenna | GNSS, OSNMA, location checks | 1 |
| SE050 dev kit | Identity key, boot states | 1 |
| ST25R3916, 125 kHz reader, I2S mics, BME688, LSM6DSOX, LTR390 | NFC, LF RFID, audio, environment, motion, light | 1 |
| Inline USB-C power meter with logging | Every power number in the plan | 1 |
| 20 W folding solar panel | 7-day listening station | 1 |
| ADALM-PLUTO | Wideband SDR baseline over USB 2 | 2 |
| Waveshare BG95-M3 Zero + SIM | Cellular backpack stand-in | 2 |
| 2 TB microSDXC (SanDisk, not Lexar) | Storage test | 2 |

## Setup

On a fresh Raspberry Pi OS (64-bit Lite) on the Pi 5:

```sh
sudo ./setup.sh            # packages, groups, udev rules, SPI/I2C on, POWER_OFF_ON_HALT=1
sudo ./setup.sh --build    # also builds the RTL-SDR Blog V4 driver, readsb and AIS-catcher
sudo reboot                # applies the bootloader setting
```

`setup.sh` is idempotent. It never touches keys, accounts or the chain.

## Bench tests

Scripts are in `bench/`. Each writes a JSON result to `results/` with the git commit,
kernel and board. Power figures come from the USB-C meter's log: export it as CSV with
`time,watts` (epoch seconds or ISO time) and pass it with `--meter-log`.

| Test | Script | Notes |
|---|---|---|
| B1 power-off draw and cold-boot cost | `bench/b1_cold_boot.sh` | `start` powers off and wakes on the RTC alarm, cycle after cycle; `report` with the meter log gives off watts, boot seconds and boot joules |
| B2 Move-mode average | manual for now | Needs the Move-mode scheduler (HONE chip wakes the CM5 per batch); budget = off draw + wakes per hour x B1 boot joules + work |
| B3 full-mode power and heat | `bench/b3_full_load.sh` | Logs temperatures and CPU frequency; also reads the Pi's under-voltage and throttle flags |
| B4 Perch on the CPU, then the Hailo | manual | CPU first (TFLite, 4 threads). The Hailo needs Perch v2 compiled to a HEF; only if the CPU misses the pass line |
| B5 speech gate | manual | Runs on a PC first with the clip set |
| B6 always-on chip | manual | Firmware for the HONE chip is its own task (C6 stands in) |
| B7 SDR decoders | `bench/b7_decoders.sh` | Time-shares the RTL-SDR between rtl_433, readsb and AIS-catcher |
| B8 wideband over USB 2 | `bench/b8_pluto_rate.sh` | Phase 2 (Pluto). Highest drop-free rate |
| B9 wideband over USB 3 | phase 2 | Same method as B8 on the USB 3 board |
| B10 LoRa light-client sync | manual | Needs the checkpoint format from hone-node |
| B11 hone-relay throughput | manual | Needs hone-relay on the board; includes HaLow |
| B12 cellular data per day | `bench/b12_lte_bytes.sh` | Phase 2 (backpack stand-in). Counts bytes on the modem's interface |
| B13 GNSS | `bench/b13_gnss.sh` | Fix time and position spread via gpsd; OSNMA status is read in u-center for now |
| B14 secure element | manual | SE050 middleware |
| B15 module ID chips | manual | EEPROM format is set by the module connector spec |
| B16 HaLow range and 900 MHz sharing | manual | WM6108 on the Pi 5 against the HaLowLink, with LoRa and the CC1101 transmitting |
| B17 phone tunnel | manual | Phone on the HaLowLink's Wi-Fi, through the Pi 5 conduit to an exit |
| B18 2 TB microSD | manual | Phase 2. Card recognized, sustained write speed |
| B19 7 days on solar | manual | Listening station on the 20 W panel |

Results go to Forgejo with this branch, never to the chain.
