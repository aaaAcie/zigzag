#!/usr/bin/env sh
set -eu

cd "$(dirname "$0")/.."
version=0.2.129
if [ "$(wasm-bindgen --version 2>/dev/null || true)" != "wasm-bindgen $version" ]; then
    echo "Install the matching CLI: cargo install wasm-bindgen-cli --version $version --locked" >&2
    exit 1
fi

cargo rustc --locked --release --lib --target wasm32-unknown-unknown --features web --target-dir target --crate-type cdylib
mkdir -p web/dist
cp web/index.html web/style.css web/app.js web/canvas.js web/worker.js web/trace_modal.js web/sample.svg web/dist/
wasm-bindgen target/wasm32-unknown-unknown/release/zigzag.wasm \
    --target web --no-typescript --out-dir web/dist/pkg
