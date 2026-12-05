## 1. Трейс

- [x] 1.1 `transcript.ts`: необязательные `at`, `requestId`, `parent` у записей Claude; поведение `raw` для витрины не меняется
- [x] 1.2 `transcript.ts`: разбор Codex `thread.*`/`turn.*`/`item.*` в `ToolCallEntry`/`ToolResultEntry`
- [x] 1.3 `src/parts/pipeline/optimize/trace.ts`: определение формата по содержимому, попытки `stdout.<n>.log`, ход по `message.id` с дедупликацией `usage`, субагенты, нормализация путей, три класса `coverage`, версия CLI, `version`
- [x] 1.4 Записанные фикстуры потоков Claude Code и Codex (вычищенные) в `test/fixtures/optimize/`; тесты трейса по сценариям спеки

## 2. Свидетели, правила, отчёт

- [x] 2.1 `optimize/history.ts`: прошлые прогоны по проекту, пайплайну (`run.json`), работе и шагу; пропуск переиспользованных; хеш записи шага из `pipeline.lock.yml`
- [x] 2.2 `optimize/rules.ts`: `chain`, `polling`, `prefetch`, `tool_scope`, `cache_rewrite`, `possible_program`; вид предложения; пороги; `rejected_candidates`
- [x] 2.3 `optimize/report.ts`: `report.md`
- [x] 2.4 Тесты правил на синтетических трейсах по сценариям спеки

## 3. Команда burnex optimize

- [x] 3.1 `src/parts/pipeline/commands/optimize.ts` (`[run] [job/step]`, `resolveRun`, поиск каталога шага, переход по `reused_from`), регистрация в `src/parts/cli/rows.ts`
- [x] 3.2 Тесты команды на журнале поддельного прогона; прошлые прогоны не меняются; эталон справки CLI

## 4. Настройка шага optimize

- [x] 4.1 Схема и разбор поля (шаг, работа, корень; `true`/`false`/блок `when`/`history`; `optimize: ['agent']` в `BUILTIN_STEP_KIND_KEY_OWNERS`) в `document/{schema,expand,model}.ts`; генерация `schema/pipeline.schema.json`
- [x] 4.2 Замок: действующее значение только в записи агентского шага; снятие в `forStepHash`; тест «включение не меняет ключи шагов»
- [x] 4.3 Исполнение: синхронный разбор после последней попытки в `run/exec/agentStep.ts` с `when`; перехват ошибки; переиспользованный шаг не разбирается
- [x] 4.4 Тесты исполнения на бэкенде `fake`: `when: success` при отказе, отказ разбора не меняет исход

## 5. Документация и проверка

- [x] 5.1 `docs/pipeline-format.md`: раздел `optimize`; `docs/run-layout.md`: каталог `optimize/`, команда `burnex optimize`
- [x] 5.2 `npm run check` и `openspec validate agent-session-optimize --strict`
- [x] 5.3 Живая проверка: `burnex optimize` по реальным прогонам `~/.burnex/runs` (Claude и Codex) — кандидаты осмысленны, `coverage` нераспознанных низкая

## 6. Правки по ревью с Astra 2026-12-05

- [x] 6.1 Признак продолжения сессии от исполнения (`OptimizeInput.continued`): `cache_rewrite` у шага-продолжения не выдвигается
- [x] 6.2 Живые прогоны: отказ `burnex optimize` «прогон ещё идёт» (выбранный и источник `reused_from`), пропуск живых в свидетелях
- [x] 6.3 Трейс: `sourceDigest` у `Read`/`NotebookRead`, `command` у оболочки, `version` 2
- [x] 6.4 Кандидаты: `calls`, `round_trips: null` без ходов, рейтинг `round_trips ?? calls`, `version` 2; текст отчёта
- [x] 6.5 `prefetch`: без вызовов с ошибкой; оболочка — только `isPlainRead` по полной команде; предупреждение у `target: mcp`
- [x] 6.6 Граница попытки рвёт серии `chain` и `polling`
- [x] 6.7 Тексты design.md, спеки и документации; `npm run check`, `openspec validate agent-session-optimize --strict`

- [x] 6.8 Контрольное ревью: строгое декодирование обёртки оболочки для `command`, таблица утилит без прототипа, кластеры коротких опций у `cat`/`wc`/`grep`/`rg`

## 7. Замер (после слияния)

- [ ] 7.1 Обучающие прогоны `android-reference.yml` с `optimize: true`, разброс базовой линии
- [ ] 7.2 Отбор кандидатов, чек-листы эквивалентности, реализация, 5 пар A/B
