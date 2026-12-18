"""Status output: counts, ages, classes, and the GPU line (rows format)."""

from __future__ import annotations

from hone_gpu_host import status


LISTING = {
    "ok": True,
    "chain_id": "hone-testnet",
    "current_epoch": 1000,
    "epoch_secs": 30,
    "total": 3,
    "count": 3,
    "summary": {"queued": 1, "claimed": 1, "completed": 1},
    "classes": {"gpu/render": {"queued": 1, "completed": 1}, "gpu/image": {"claimed": 1}},
    "jobs": [
        {"job_id": "j1", "status": "queued", "job_class": "gpu/render", "runtime_id": "rt-1",
         "age_epochs": 12, "fee": 0},
        {"job_id": "j2", "status": "claimed", "job_class": "gpu/image", "runtime_id": "rt-2",
         "age_epochs": 4, "fee": 7, "claimed_by": "beastly-gpu", "lease_id": "l2",
         "lease_expires_epoch": 1090, "lease_expired": False},
        {"job_id": "j3", "status": "completed", "job_class": "gpu/render",
         "runtime_id": "rt-1", "age_epochs": 40, "fee": 0, "attested_by": "beastly-gpu"},
    ],
}

LINE = {"rows": [
    {"id": "birderlands-art-1", "holder": True, "effective": -70},
    {"id": "comfy-1", "holder": False, "effective": -11, "wait_secs": 1769},
]}


def test_render_counts_classes_and_ages():
    text = status.render(LISTING, "beastly-gpu", LINE)
    assert "beastly-gpu" in text
    assert "hone-testnet" in text and "epoch 1000" in text
    assert "queued 1" in text and "claimed 1" in text and "completed 1" in text
    assert "gpu/render" in text and "gpu/image" in text
    assert "age 6m" in text           # 12 epochs * 30 s
    assert "leased by beastly-gpu until 1090" in text
    assert "attested by beastly-gpu" in text


def test_render_line_holder_and_next_waiter():
    text = status.render(LISTING, "beastly-gpu", LINE)
    assert "held by birderlands-art-1" in text
    assert "1 waiting, next comfy-1" in text
    assert "waited 1769s" in text


def test_expired_lease_is_called_out():
    listing = dict(LISTING)
    listing["jobs"] = [dict(LISTING["jobs"][1], lease_expired=True)]
    listing["count"] = 1
    text = status.render(listing, "beastly-gpu")
    assert "EXPIRED, claimable" in text


def test_empty_market():
    listing = {"chain_id": "hone-testnet", "current_epoch": 1, "epoch_secs": 30,
               "total": 0, "count": 0, "summary": {}, "classes": {}, "jobs": []}
    text = status.render(listing, "host-a")
    assert "(no jobs)" in text


def test_unreachable_node_is_reported_not_raised():
    class Broken:
        def jobs(self, **kwargs):
            from hone_gpu_host.client import NodeUnreachable

            raise NodeUnreachable("connection refused")

    text = status.status_text(Broken(), "host-a")
    assert "node unreachable" in text
