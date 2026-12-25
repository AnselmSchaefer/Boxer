#!/bin/bash
# Builds web/boxer.wasm (the native Firefox components-v4 component, zero JS glue) and the server.
#   ./scripts/build.sh            both, release
#   ./scripts/build.sh app        only the component
set -euo pipefail
cd "$(dirname "$0")/.."

(
  cd app
  RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-unknown-unknown
)
wasm-tools component new app/target/wasm32-unknown-unknown/release/boxer.wasm -o web/boxer.wasm
node scripts/hoist-callbacks.mjs web/boxer.wasm
echo "web/boxer.wasm: $(stat -c %s web/boxer.wasm) bytes"

if [[ "${1:-}" != "app" ]]; then
  # Laravel reads server/.env (port, size, seed); it is not checked in.
  [ -f server/.env ] || cp server/.env.example server/.env
  (cd server && cargo build --release)
  echo "server/target/release/boxer-server"
fi
