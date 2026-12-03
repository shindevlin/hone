"""Readers feed the core. Each module exposes add_args(group) and run(core, stop, args).

run() is started in its own thread, must return soon after `stop` (a threading.Event)
is set, and should reconnect by itself when its device or endpoint drops.
"""

import importlib

AVAILABLE = ("mesh", "gps", "sdr", "hyfix", "lora", "hooks")


def load(name: str):
    if name not in AVAILABLE:
        raise ValueError(f"unknown reader {name!r}; choose from {', '.join(AVAILABLE)}")
    return importlib.import_module(f"{__name__}.{name}")
