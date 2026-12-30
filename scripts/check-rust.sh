#!/usr/bin/env bash
# Проверка кода на Rust: сборка, тесты и clippy рабочего пространства rust/.
# rustup ставит cargo в ~/.cargo/bin и не всегда правит PATH оболочки.
set -euo pipefail
cd "$(dirname "$0")/../rust"
if ! command -v cargo >/dev/null 2>&1; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null 2>&1 || { echo "cargo не найден: установите Rust через https://rustup.rs" >&2; exit 1; }
cargo test --workspace --quiet
cargo clippy --workspace --all-targets --quiet -- -D warnings
