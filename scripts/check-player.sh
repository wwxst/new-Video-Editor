#!/usr/bin/env bash
# Local verification helper: build/test/clippy with the workspace toolchain.
set -u
export PATH="/c/Users/ww/.rustup/toolchains/stable-x86_64-pc-windows-gnu/bin:$PATH"
export ARCLINE_FFMPEG_DIR="${ARCLINE_FFMPEG_DIR:-$HOME/.local/toolchains/ffmpeg-9.1-lgpl}"
export PATH="$ARCLINE_FFMPEG_DIR/bin:$HOME/.local/toolchains/mingw64/bin:$PATH"
cd "$(dirname "$0")/.." || exit 2
exec cargo "$@"