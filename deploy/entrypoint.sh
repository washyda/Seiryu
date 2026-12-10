#!/bin/sh
set -eu

DATA_DIR="${SEIRYU_DATA_DIR:-/app/data}"
CACHE_DIR="${BUN_INSTALL_CACHE_DIR:-${SEIRYU_BUN_CACHE_DIR:-/cache/bun}}"

if [ "$(id -u)" -eq 0 ]; then
    mkdir -p "$DATA_DIR" "$CACHE_DIR"
    find "$DATA_DIR" "$CACHE_DIR" \( ! -user 10001 -o ! -group 10001 \) -exec chown -h 10001:10001 {} +
    export HOME=/app
    exec setpriv --reuid=10001 --regid=10001 --init-groups /usr/local/bin/seiryu "$@"
fi

exec /usr/local/bin/seiryu "$@"
