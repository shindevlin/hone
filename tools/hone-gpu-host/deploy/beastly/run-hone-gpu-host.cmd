@echo off
rem Template for the scheduled task's wrapper. install-service.ps1 writes the
rem configured copy to X:\ferry\hone-data\gpu-jobs\run-hone-gpu-host.cmd, because
rem the account name and paths are per machine; keep this file as documentation.
set "HONE_NODE_URL=http://127.0.0.1:4242"
set "HONE_CHAIN_ID=hone-testnet"
set "HONE_GPU_HOST_ID=beastly-gpu"
set "HONE_GPU_PYTHON=X:\Python\python.exe"
set "HONE_GPU_WORK_DIR=X:\ferry\hone-data\gpu-jobs"
set "HONE_GPU_LOG_FILE=X:\ferry\hone-data\logs\hone-gpu-host.jsonl"
"X:\Python\python.exe" "X:\ferry\tools\hone-gpu-host\hone-gpu-host.py" run
