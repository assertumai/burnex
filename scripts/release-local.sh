#!/usr/bin/env bash
# Собирает burnex из текущего рабочего каталога и публикует его как
# отдельный, независимый от дальнейших правок релиз, на который смотрит
# глобальная команда `burnex`.
#
# Идея: /opt/homebrew/bin/burnex указывает на
# ~/.burnex/releases/current/dist/src/bin.js, а current — это symlink,
# который атомарно переключается на новую директорию релиза. Пересборка в
# рабочем каталоге (`npm run build`, `npm run dev` и т.п.) никак не трогает
# уже опубликованный релиз — глобальный burnex, которым пользуется,
# например, прогон assertum, продолжает работать со старой версией, пока этот
# скрипт не будет запущен явно.
#
# Раскладку релиза (состав каталога, зависимости, переключение current) знает
# один install.sh; здесь остаётся сборка и имя релиза <ts>-<sha>[-dirty].
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# BURNEX_RELEASES_DIR, как и прежде, — любой каталог: install.sh в режиме
# --from-dir берёт его вместо $BURNEX_HOME/releases.
# Прежние имена STEPCAST_* читаются один выпуск переходного периода.
RELEASES_DIR="${BURNEX_RELEASES_DIR:-${STEPCAST_RELEASES_DIR:-${BURNEX_HOME:-${STEPCAST_HOME:-$HOME/.burnex}}/releases}}"

cd "$REPO_DIR"

echo "==> npm run build"
npm run build
echo "==> cargo build --release"
command -v cargo >/dev/null 2>&1 || PATH="$HOME/.cargo/bin:$PATH"
(cd rust && cargo build --release --locked --quiet -p burnex)

REV="$(git rev-parse --short HEAD 2>/dev/null || echo nogit)"
DIRTY=""
if ! git diff --quiet 2>/dev/null || ! git diff --cached --quiet 2>/dev/null; then
  DIRTY="-dirty"
fi
VERSION="$(date -u +%Y%m%dT%H%M%SZ)-${REV}${DIRTY}"

echo "==> Собираю независимый релиз $VERSION"
# Паспорт установки и лаунчер в этом режиме не трогаются: релиз из рабочего
# дерева — путь разработки, а не установка.
bash "$REPO_DIR/scripts/install.sh" --from-dir "$REPO_DIR" --name "$VERSION"

# Каждый релиз — отдельный каталог с зависимостями (~50 МБ), и сам он не
# исчезает. Остаются новый и два предыдущих: откат и прогоны, запущенные до
# переключения current. Убираются только каталоги с именем этого скрипта
# <ts>-<sha>; релизы установки install.sh (версия, ссылка) не трогаются.
KEEP=3
shopt -s nullglob
LOCAL_RELEASES=("$RELEASES_DIR"/[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]T[0-9][0-9][0-9][0-9][0-9][0-9]Z-*)
shopt -u nullglob
# Имя начинается с метки времени UTC, поэтому порядок glob — хронологический.
for ((i = 0; i < ${#LOCAL_RELEASES[@]} - KEEP; i++)); do
  [ "${LOCAL_RELEASES[i]}" != "$RELEASES_DIR/$VERSION" ] || continue
  echo "==> Убираю старый релиз ${LOCAL_RELEASES[i]##*/}"
  rm -rf "${LOCAL_RELEASES[i]}"
done

echo "==> Готово: $RELEASES_DIR/current -> $RELEASES_DIR/$VERSION"
echo "    Глобальный burnex (если настроен через bin-symlink) уже использует новую версию."
