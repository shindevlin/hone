from types import SimpleNamespace

import pytest

from hone_meshtastic.readers import lora, sdr


class _Core:
    def sensor_id(self, name):
        return f"josh/{name}"


def test_sdr_sources_default_and_many():
    core = _Core()
    base = SimpleNamespace(sdr_source=None, sdr_sensor="grouchly-sdr", sdr_host="h", sdr_port=1234)
    assert sdr.sources(core, base) == [("josh/grouchly-sdr", "h", 1234)]
    base.sdr_source = ["nebra-sdr=127.0.0.1:1235", "x/g-sdr=192.168.68.72:1234"]
    assert sdr.sources(core, base) == [("josh/nebra-sdr", "127.0.0.1", 1235),
                                       ("x/g-sdr", "192.168.68.72", 1234)]
    base.sdr_source = ["bad"]
    with pytest.raises(ValueError):
        sdr.sources(core, base)


def test_lora_follow_keeps_place_and_handles_rotation(tmp_path):
    p = tmp_path / "rx.jsonl"
    p.write_text('{"freq":905.1,"rssi":-113,"stat":-1,"t":1796316953.5}\n{"freq":904')
    pos = {}
    got = lora.follow_once(p, pos)
    assert len(got) == 1  # half-written line waits
    r = lora.to_reading(got[0])
    assert r["k"] == "rxpk" and r["t"] == 1796316953 and lora.value_of(r) == -113.0
    with p.open("a") as f:
        f.write('.7,"rssi":-114}\n')
    assert [lora.to_reading(x)["freq"] for x in lora.follow_once(p, pos)] == [904.7]
    assert lora.follow_once(p, pos) == []
    p.write_text('{"freq":1}\n')  # truncated / rewritten
    assert len(lora.follow_once(p, pos)) == 1
    assert lora.to_reading("not json") is None
