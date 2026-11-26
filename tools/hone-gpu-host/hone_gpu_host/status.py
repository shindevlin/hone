"""Human output for the job market: queued, leased and done, with counts and age.

Backed by the node's `GET /api/runtime/jobs`, so the same numbers are available
to anyone - `hone-gpu-host status`, curl, or the dashboard - and the host's own
view is not a private bookkeeping file.
"""

from __future__ import annotations

from .client import HoneClient, NodeError, NodeUnreachable

ORDER = ("queued", "claimed", "completed", "expired")


def _age(epochs: float, epoch_secs: float) -> str:
    secs = int(epochs * epoch_secs)
    if secs < 90:
        return f"{secs}s"
    if secs < 5400:
        return f"{secs // 60}m"
    if secs < 172800:
        return f"{secs // 3600}h"
    return f"{secs // 86400}d"


def collect(client: HoneClient, class_prefix: str | None = None) -> dict:
    listing = client.jobs(class_prefix=class_prefix, limit=500)
    listing.setdefault("epoch_secs", 30)
    return listing


def render(listing: dict, host_id: str = "", line_status: dict | None = None) -> str:
    epoch_secs = float(listing.get("epoch_secs") or 30)
    summary = listing.get("summary") or {}
    jobs = listing.get("jobs") or []
    out = []
    out.append(
        f"HONE GPU HOST  {host_id or '(host id unset)'}   "
        f"node chain {listing.get('chain_id', '?')}  epoch {listing.get('current_epoch', '?')}"
    )
    if line_status is not None:
        out.append(_render_line(line_status))
    if listing.get("degraded"):
        out.append(f"note: {listing['degraded']}")

    counts = "  ".join(f"{name} {int(summary.get(name, 0))}" for name in ORDER)
    out.append(f"JOBS  total {listing.get('total', len(jobs))}  |  {counts}")

    classes = listing.get("classes") or {}
    if classes:
        parts = []
        for name in sorted(classes):
            by_status = classes[name] or {}
            bits = ", ".join(f"{k} {v}" for k, v in sorted(by_status.items()) if v)
            parts.append(f"{name or '(none)'}[{bits}]")
        out.append("CLASSES  " + "  ".join(parts))

    if not jobs:
        out.append("  (no jobs)")
        return "\n".join(out)

    rows = []
    for index, job in enumerate(jobs, start=1):
        status = str(job.get("status", "?")).lower()
        age = job.get("age_epochs")
        age_text = _age(float(age), epoch_secs) if age is not None else "?"
        runtime = job.get("runtime_id", "?")
        klass = job.get("job_class", "?")
        extra = ""
        if status == "claimed":
            lease = job.get("lease_id", "")
            expired = job.get("lease_expired")
            extra = f"  leased by {job.get('claimed_by', '?')}" + (" (EXPIRED, claimable)" if expired else "")
            if lease and not expired:
                extra += f" until {job.get('lease_expires_epoch', '?')}"
        elif status == "completed":
            extra = f"  attested by {job.get('attested_by', '?')}"
        rows.append(
            f"{index:>3} {status:<9} {klass:<18} {runtime:<22} age {age_text:<5} "
            f"fee {job.get('fee', 0)}{extra}"
        )
    out.extend(rows)
    return "\n".join(out)


def _render_line(status: dict) -> str:
    # The lane reports `rows` (older builds said `entries`): one row per ticket,
    # `holder` true for the one with the card, `effective` is the priority after
    # aging and cost (more negative = sooner, as gpu_lease.py counts).
    rows = status.get("rows") or status.get("entries") or []
    holder = next((e for e in rows if e.get("holder")), None)
    waiting = [e for e in rows if not e.get("holder")]
    bits = ["GPU line:"]
    if holder:
        bits.append(f"held by {holder.get('id')} (prio {holder.get('effective', holder.get('priority'))})")
    else:
        bits.append("free")
    if waiting:
        soonest = sorted(waiting, key=lambda e: e.get("effective", e.get("priority", 0)))[0]
        effective = soonest.get("effective", soonest.get("priority"))
        waited = soonest.get("wait_secs")
        waited_text = f", waited {int(waited)}s" if isinstance(waited, (int, float)) else ""
        bits.append(f"{len(waiting)} waiting, next {soonest.get('id')} "
                    f"(prio {effective}{waited_text})")
    else:
        bits.append("nobody waiting")
    return "  ".join(bits)


def status_text(client: HoneClient, host_id: str = "", class_prefix: str | None = None,
                line_status: dict | None = None) -> str:
    try:
        listing = collect(client, class_prefix)
    except NodeUnreachable as exc:
        return f"HONE GPU HOST  {host_id}\nnode unreachable: {exc}"
    except NodeError as exc:
        return f"HONE GPU HOST  {host_id}\nnode refused: {exc}"
    return render(listing, host_id, line_status)
