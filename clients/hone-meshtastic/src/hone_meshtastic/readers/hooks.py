"""The `hooks` reader: records every source the owner turned on (see hooks/).

    hone-meshtastic run --readers hooks

Sources are found with `hone-meshtastic hooks scan` and turned on or off with
`hooks on|off`. The running recorder follows those changes within seconds.
"""

from __future__ import annotations

import os
import threading
from pathlib import Path
from typing import Any


def add_args(group) -> None:
    group.add_argument("--adsb-poll", type=float, default=15.0,
                       help="seconds between ADS-B aircraft snapshots (hooks)")
    group.add_argument("--ha-poll", type=float, default=60.0,
                       help="seconds between Home Assistant state reads (hooks)")
    group.add_argument("--rns-stats", type=float, default=300.0,
                       help="seconds between Reticulum interface and path snapshots (hooks)")
    group.add_argument("--rns-config", default=os.environ.get("HONE_RNS_CONFIG"),
                       help="Reticulum config dir of the running rnsd (default: RNS's own)")


def run(core: Any, stop: threading.Event, args: Any) -> None:
    from ..hooks.runner import Runner
    from ..hooks.sources import SourceList
    Runner(core, SourceList(Path(args.data_dir)), args).run(stop)
