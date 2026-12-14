#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
if [[ ! -t 0 && -z "${RECORDER_TERMINAL:-}" ]] && command -v x-terminal-emulator >/dev/null; then
    exec x-terminal-emulator -e env RECORDER_TERMINAL=1 bash "$PWD/Install.sh"
fi
trap 'echo "Installation failed. Check the messages above."; if [[ -t 0 ]]; then read -rp "Press Enter to close."; fi' ERR
if (( EUID == 0 )); then echo "Run as your desktop user without sudo."; exit 1; fi
export PATH="$HOME/.cargo/bin:$PATH"
if command -v apt-get >/dev/null; then
    packages=(python3 python3-pip python3-tk curl build-essential pkg-config libasound2-dev
        libpipewire-0.3-dev libclang-dev libv4l-dev libudev-dev libxcb1-dev libxkbcommon-dev
        libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libwayland-dev libx11-dev
        gstreamer1.0-pipewire gstreamer1.0-plugins-base pipewire xdg-desktop-portal xdg-user-dirs)
    missing=()
    for pkg in "${packages[@]}"; do
        if ! dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q 'install ok installed'; then
            missing+=("$pkg")
        fi
    done
    if (( ${#missing[@]} )); then
        sudo apt-get update
        sudo apt-get install -y "${missing[@]}"
    fi
fi
python3 -I -c 'import sys, pip, tkinter; assert sys.version_info >= (3,10), "Python 3.10+ required"'
if ! command -v cargo >/dev/null; then
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
fi
python3 -I scripts/launcher.py install
