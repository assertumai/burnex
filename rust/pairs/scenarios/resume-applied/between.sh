$BURNEX apply "$(basename "$RUN_DIR")" --job make
test "$(cat made.txt)" = made
