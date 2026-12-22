from hone_meshtastic.chain import Spool


class Node:
    calls = 0

    def post(self, path, body):
        self.calls += 1
        return (429, "rate limit") if self.calls == 3 else (200, {"ok": True})


def test_flush_stops_at_429_and_keeps_the_rest_in_order(tmp_path):
    s = Spool(tmp_path)
    s._items = [{"path": "/api/sensor/commit", "body": {"sensor_id": str(n)}, "tries": 0} for n in range(6)]
    node = Node()
    s.flush(node)
    assert node.calls == 3
    assert [i["body"]["sensor_id"] for i in s._items] == ["2", "3", "4", "5"]
