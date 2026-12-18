from types import SimpleNamespace

import pytest
from meshtastic.protobuf import channel_pb2

from hone_meshtastic import ports
from hone_meshtastic.channel import ChannelError, ensure_channel, psk_bytes

R = channel_pb2.Channel.Role


class FakeNode:
    def __init__(self, used=()):
        self.channels = []
        for i in range(8):
            c = channel_pb2.Channel(index=i, role=R.PRIMARY if i == 0 else R.DISABLED)
            self.channels.append(c)
        for i, (name, key) in enumerate(used, start=1):
            self.channels[i].role = R.SECONDARY
            self.channels[i].settings.name = name
            self.channels[i].settings.psk = key
        self.written = []

    def writeChannel(self, idx):
        self.written.append(idx)


def test_adds_channel_in_first_free_slot():
    n = FakeNode(used=[("other", b"\x01")])
    assert ensure_channel(n, "hone", "default") == (2, "added")
    assert n.channels[2].settings.name == "hone" and n.channels[2].role == R.SECONDARY
    assert bytes(n.channels[2].settings.psk) == b"\x01" and n.written == [2]


def test_existing_channel_left_alone():
    n = FakeNode(used=[("hone", b"\x01")])
    assert ensure_channel(n, "hone", "default") == (1, "present") and n.written == []


def test_wrong_key_is_fixed():
    n = FakeNode(used=[("hone", b"\x99" * 32)])
    assert ensure_channel(n, "hone", "default") == (1, "key updated")


def test_dry_run_writes_nothing():
    n = FakeNode()
    assert ensure_channel(n, "hone", "default", dry_run=True)[1].startswith("would add")
    assert n.written == []


def test_full_radio_raises():
    n = FakeNode(used=[(f"c{i}", b"\x01") for i in range(7)])
    with pytest.raises(ChannelError):
        ensure_channel(n, "hone")


def test_psk_spellings():
    assert psk_bytes("none") == b"\x00" and psk_bytes("simple2") == b"\x03"
    assert psk_bytes("0x" + "ab" * 32) == b"\xab" * 32
    with pytest.raises(ValueError):
        psk_bytes("hunter2")


def test_detect_prefers_known_radios(monkeypatch):
    infos = [
        SimpleNamespace(device="COM3", vid=0x8087, description="Intel BT", manufacturer=None, product=None),
        SimpleNamespace(device="COM7", vid=0x2886, description="USB Serial", manufacturer="Seeed", product=None),
        SimpleNamespace(device="/dev/ttyACM0", vid=0x303A, description="USB JTAG/serial", manufacturer="Espressif", product=None),
    ]
    import serial.tools.list_ports as lp
    monkeypatch.setattr(lp, "comports", lambda: infos)
    monkeypatch.setattr(ports.sys, "platform", "win32")
    found = [p.device for p in ports.detect_ports()]
    assert found == ["COM7", "/dev/ttyACM0"]


def test_detect_never_guesses_a_gps(monkeypatch):
    infos = [SimpleNamespace(device="/dev/ttyACM0", vid=0x1546, description="u-blox 7",
                             manufacturer="u-blox AG", product=None)]
    import serial.tools.list_ports as lp
    monkeypatch.setattr(lp, "comports", lambda: infos)
    monkeypatch.setattr(ports.sys, "platform", "linux")
    monkeypatch.setattr(ports.glob, "glob", lambda pat: ["/dev/ttyACM0"] if "ACM" in pat else [])
    assert ports.detect_ports() == []
