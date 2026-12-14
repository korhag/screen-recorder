#!/usr/bin/env bash
set -eu
cd -- "$(dirname -- "$0")"
python3 -I scripts/launcher.py uninstall
