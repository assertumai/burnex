#!/usr/bin/env bash
# Собирает готовый архив Burnex для этой платформы: программа на Rust, движок на
# Node для плагинов на JS, страница и ресурсы. Ставит его `install.sh --archive`.
#
#   bash scripts/pack-release.sh [КАТАЛОГ]     # по умолчанию dist-release/
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "${1:-$REPO_DIR/dist-release}"
OUT="$(cd "${1:-$REPO_DIR/dist-release}" && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/burnex-pack.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# Раскладку релиза знает один install.sh, сборку — release-local.sh: здесь только архив.
BURNEX_RELEASES_DIR="$WORK" bash "$REPO_DIR/scripts/release-local.sh"
RELEASE="$(cd "$WORK/current" && pwd -P)"
VERSION="$(sed -n 's/^  "version": "\([^"]*\)",*$/\1/p' "$RELEASE/package.json" | head -n 1)"
NAME="burnex-$VERSION-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m).tar.gz"

# Тесты сборки в поставке не нужны.
tar -czf "$OUT/$NAME" -C "$RELEASE" --exclude './dist/test' --exclude './dist/ui-test*' .
if command -v shasum >/dev/null 2>&1; then (cd "$OUT" && shasum -a 256 "$NAME" >"$NAME.sha256"); else (cd "$OUT" && sha256sum "$NAME" >"$NAME.sha256"); fi
echo "==> $OUT/$NAME"
