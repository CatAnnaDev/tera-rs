#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

CONFIG="${CONFIG:-tera-bot-asura.json}"
CHARACTER="${1:-Blap}"

if [ ! -f "$CONFIG" ]; then
    echo "Config not found: $CONFIG (run the script from tera-rs)" >&2
    exit 1
fi

echo "[start-bot] build release..."
cargo build --release -p tera-bot

echo "[start-bot] config=$CONFIG character=$CHARACTER"
echo "[start-bot] game open -> piggyback | game closed -> own tunnel + auto-release"
exec ./target/release/tera-bot --config "$CONFIG" --character "$CHARACTER"
