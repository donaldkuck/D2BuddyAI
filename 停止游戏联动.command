#!/bin/zsh
cd "${0:A:h}" || exit 1
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
exec python3 scripts/watch_dota.py stop
