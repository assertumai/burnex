# Ответить на ожидание первого прогона чужим шагом, после отказа — перезапуском, а второму прогону — «ok».
umask 077
run_of() { for dir in "$RUNS"/*/*/; do [ -L "${dir%/}" ] || [ "${dir%/}" = "$1" ] || [ ! -f "$dir/events.ndjson" ] || { echo "${dir%/}"; return; }; done; }
waited() {
  until run=$(run_of "$1"); [ -n "$run" ]; do sleep 0.05; done
  until wait=$(sed -n 's/.*"kind":"decision.awaiting".*"wait_id":"\([^"]*\)".*/\1/p' "$run/events.ndjson" | head -1); [ -n "$wait" ]; do sleep 0.05; done
}
put() { mkdir -p "$run/decisions"; printf '%s' "$1" > "$run/decisions/.ответ"; mv "$run/decisions/.ответ" "$run/decisions/$wait.json"; }
waited ""
put '{"outcome":"again","restart_from":"ship/нет"}'
until grep -q decision.refused "$run/events.ndjson"; do sleep 0.05; done
put '{"outcome":"again","restart_from":"ship/build","reason":"собрать заново"}'
waited "$run"
put '{"outcome":"ok"}'
