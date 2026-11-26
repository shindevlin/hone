#!/usr/bin/env python
"""Launcher so the host runs from anywhere, including a Windows scheduled task:

    X:\\Python\\python.exe X:\\ferry\\tools\\hone-gpu-host\\hone-gpu-host.py status
    X:\\Python\\python.exe X:\\ferry\\tools\\hone-gpu-host\\hone-gpu-host.py run
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from hone_gpu_host.cli import main  # noqa: E402

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
