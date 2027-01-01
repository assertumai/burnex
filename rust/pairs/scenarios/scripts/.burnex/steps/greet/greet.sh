#!/bin/sh
echo "привет: $(cat "$BURNEX_INPUT" | tr -d '\n ')"
echo '{"greeted": true}' > "$BURNEX_OUTPUT"
