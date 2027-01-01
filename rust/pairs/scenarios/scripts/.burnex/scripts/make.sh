#!/bin/sh
echo "доводы: $*"
echo "вход: $(cat "$BURNEX_INPUT" | tr -d '\n ')"
printf '{"slug": "%s", "made": true}\n' "$2" > "$BURNEX_OUTPUT"
