---
title: Расписания и уведомления
description: Запуск пайплайна по cron из демона витрины и уведомления о том, что прогон ждёт, упал или момент расписания пропущен.
---

Пайплайн обслуживания — обновление зависимостей, ночная проверка, недельный отчёт — обычный пайплайн с записью `triggers.schedule`. Расписания запускает демон витрины, а хуки `notify` сообщают, что произошло, не заставляя открывать браузер.

## Ночной пайплайн

```yaml
version: 1
kind: pipeline
name: nightly-deps
triggers:
  schedule:
    - { cron: "0 3 * * 1-5", timezone: Europe/Berlin }
budget: { cost: $3, wallclock: 40m }
jobs:
  upgrade:
    budget: { cost: $2 }
    until: { max_iterations: 3, check: [{ cmd: npm test }] }
    steps:
      - id: bump
        agent: claude
        prompt: Обнови патч-версии зависимостей и почини то, что сломалось.
        permissions: { mode: acceptEdits }
        timeout: 20m
        expect: [{ changed_only: ["package.json", "package-lock.json", "src/**"] }]
```

`cron` — пять полей crontab (`*`, числа, диапазоны, списки, шаги; без имён месяцев и дней и без макросов вроде `@daily`); `timezone` — имя пояса IANA, без него — пояс машины. `burnex lint` отклоняет неразборчивое выражение, неизвестный пояс и расписание, которое никогда не сработает (`0 0 30 2 *`), и предупреждением напоминает, что расписанию нужен демон.

## Как включить

```bash
burnex up                            # демон запускает расписания, пока поднят
burnex schedule enable               # сервис триггеров по умолчанию выключен
burnex schedule                      # записи: ближайшее и последнее срабатывание, пауза
burnex schedule pause nightly#0      # пропускать моменты записи до снятия паузы
burnex schedule resume nightly#0
burnex schedule disable
```

Запись адресуется как `<пайплайн>#<номер>`; пайплайн — путь, имя файла или имя без расширения. `burnex schedule` работает и без демона и первой же строкой прямо говорит, когда ничего не сработает. Экран Schedule в витрине показывает то же и даёт **Pause**/**Resume**, **Run now** и последние решения сервиса.

Что делает сервис:

- **Выключен по умолчанию.** Обновлённый burnex не начинает тратить подписку сам. Моменты, прошедшие, пока сервис был выключен, не догоняются.
- **Один прогон на момент.** Последний рассмотренный момент записывается до запуска прогона — перезапуск демона его не повторит.
- **Догон после сна.** Если демон лежал или машина спала, запускается не больше одного пропущенного момента — самого позднего — и только в окне `ui.triggers.max_catchup_hours` (по умолчанию 2 часа, только домашний конфиг). Более ранние пропускаются как `missed`.
- **Без наложения.** Если ещё идёт прогон того же пайплайна, момент пропускается как `overlap`. Если последний прогон упёрся в окно лимита подписки и оно не сброшено — как `reset_window`.
- **Не давать Mac уснуть.** `ui.triggers.keep_awake: true` (macOS, домашний конфиг) держит `caffeinate` на время прогона по расписанию. Закрытая крышка всё равно усыпляет машину.

Машина, на которой демон не живёт постоянно, может звать тот же пайплайн из cron или launchd: `burnex run <пайплайн> --scheduled <момент ISO 8601> --schedule-entry <номер>`.

## Уведомления

`notify` в `~/.burnex/config.yml` (или в `.burnex/config.yml` проекта) отправляет события командой оболочки, вебхуком или обоими:

```yaml
# ~/.burnex/config.yml — уведомление macOS
notify:
  command: >-
    osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title "burnex"' -e 'end run' "$BURNEX_NOTIFY_MESSAGE"
  events: [decision_waiting, run_failed, schedule_skipped]
```

| Событие | Когда |
|---|---|
| `decision_waiting` | шаг `decision` ждёт человека |
| `budget_exceeded` | превышен потолок расхода (один раз за прогон) |
| `run_failed` | прогон завершился отказом |
| `run_finished` | прогон завершился иначе: успехом, отменой |
| `schedule_skipped` | момент расписания пропущен (`overlap`, `reset_window`, `missed`) или прогон не запустился; пауза уведомления не шлёт |

Команда получает событие JSON-ом на stdin и переменные `BURNEX_NOTIFY_EVENT`, `BURNEX_NOTIFY_MESSAGE` и `BURNEX_NOTIFY_URL` (ссылка на прогон в витрине); `webhook` отправляет тот же JSON `POST`-ом. Доставка никогда не меняет исход прогона: неудача пишется в `~/.burnex/notify.log` и коротким предупреждением. Прогон, убитый без записи завершения (`kill -9`, отключение питания), о нём сообщить не может.

## В справочнике

[Расписание](/burnex/ru/reference/pipeline-format/#расписание-triggersschedule), [`burnex schedule`](/burnex/ru/reference/run-layout/#расписания-burnex-schedule), [уведомления](/burnex/ru/reference/config/#уведомления-notify).
