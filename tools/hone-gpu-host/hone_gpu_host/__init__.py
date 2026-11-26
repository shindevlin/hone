"""hone-gpu-host: claim HONE runtime jobs of class gpu/* and run them on the 3090.

See README.md. The loop lives in host.py, the GPU line in lease.py, the job
market in client.py, and the three runtime kinds in runtimes.py + run_job.py.
"""

__all__ = ["client", "config", "host", "lease", "runtimes", "signing", "status"]
__version__ = "1.0.0"
