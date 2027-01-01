#!/usr/bin/env bash
# Проверка кода на Rust: тесты рабочего пространства rust/ (в том числе парные прогоны
# Node ↔ Rust) и clippy. Недостающие предпосылки готовит сама: пропустить нечего.
# rustup ставит cargo в ~/.cargo/bin и не всегда правит PATH оболочки.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null 2>&1; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null 2>&1 || { echo "cargo не найден: установите Rust через https://rustup.rs" >&2; exit 1; }

# Эталон парных прогонов — собранный движок; сборка старше исходников дала бы сверку с прошлым.
[ -d node_modules ] || npm ci
if [ ! -e dist/src/bin.js ] || [ -n "$(find src ui package.json tsconfig.json -type f -newer dist/src/bin.js -print -quit)" ]; then
  npm run build
fi
# Пакеты WASM, на которых проверяется песочница, собираются под эту цель.
if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx wasm32-wasip2; then
  rustup target add wasm32-wasip2
fi

cd rust
cargo clippy --workspace --all-targets --quiet -- -D warnings
cargo test --workspace --quiet
