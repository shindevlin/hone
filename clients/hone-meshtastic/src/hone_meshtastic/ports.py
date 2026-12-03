"""Find Meshtastic radios on USB serial, on Linux and Windows."""

from __future__ import annotations

import glob
import sys
from dataclasses import dataclass
from typing import List

# USB vendor ids seen on Meshtastic hardware.
KNOWN_VIDS = {
    0x303A: "Espressif native USB (Heltec V3/V4, T-Beam Supreme, Station G2)",
    0x10C4: "Silicon Labs CP210x (Heltec V2, T-Beam, RAK)",
    0x1A86: "WCH CH340/CH9102 (Heltec, LilyGo)",
    0x239A: "Adafruit nRF52 bootloader (RAK4631, T-Echo)",
    0x2886: "Seeed (SenseCAP T1000-E, XIAO, Wio Tracker)",
    0x0403: "FTDI",
    0x2E8A: "Raspberry Pi RP2040",
}

NAME_HINTS = ("meshtastic", "heltec", "t-beam", "tbeam", "sensecap", "rak", "lilygo",
              "cp210", "ch340", "ch9102", "esp32", "seeed", "wio")


@dataclass
class Port:
    device: str
    description: str
    reason: str
    score: int


def detect_ports() -> List[Port]:
    """Likely Meshtastic serial ports, best match first."""
    found: List[Port] = []
    seen = set()
    try:
        from serial.tools import list_ports  # pyserial, a meshtastic dependency
        infos = list(list_ports.comports())
    except ImportError:
        infos = []
    for p in infos:
        desc = " ".join(filter(None, [p.description, p.manufacturer, p.product]))
        score, reason = 0, ""
        if p.vid in KNOWN_VIDS:
            score, reason = 2, KNOWN_VIDS[p.vid]
        elif any(h in desc.lower() for h in NAME_HINTS):
            score, reason = 1, "name looks like a Meshtastic radio"
        if score:
            found.append(Port(p.device, desc or p.device, reason, score))
        if score or p.vid is not None:
            # a port with a known non-Meshtastic USB id (a GPS, a Flipper) is never a guess
            seen.add(p.device)
    if not sys.platform.startswith("win"):
        for dev in sorted(glob.glob("/dev/ttyUSB*") + glob.glob("/dev/ttyACM*")):
            if dev not in seen:
                found.append(Port(dev, dev, "USB serial device", 0))
    found.sort(key=lambda x: -x.score)
    return found
