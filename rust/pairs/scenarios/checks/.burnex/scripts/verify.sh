#!/bin/sh
# Принимает вывод шага со словом good; иначе называет причину в output.json.
out=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["stdout"])' "$BURNEX_INPUT")
echo "читаю $(basename "$out")"
if grep -q good "$out"; then exit 0; fi
printf '{"reason":"в выводе нет слова good"}' > "$BURNEX_OUTPUT"
exit 1
