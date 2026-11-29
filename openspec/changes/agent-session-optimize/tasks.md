## 1. Трейс

- [x] 1.1 `transcript.ts`: необязательные `at`, `requestId`, `parent` у записей Claude; поведение `raw` для витрины не меняется
- [x] 1.2 `transcript.ts`: разбор Codex `thread.*`/`turn.*`/`item.*` в `ToolCallEntry`/`ToolResultEntry`
- [x] 1.3 `src/parts/pipeline/optimize/trace.ts`: определение формата по содержимому, попытки `stdout.<n>.log`, ход по `message.id` с дедупликацией `usage`, субагенты, нормализация путей, три класса `coverage`, версия CLI, `version`
- [x] 1.4 Записанные фикстуры потоков Claude Code и Codex (вычищенные) в `test/fixtures/optimize/`; тесты трейса по сценариям спеки

## 2. Свидетели, правила, отчёт

- [ ] 2.1 `optimize/history.ts`: прошлые прогоны по проекту, пайплайну (`run.json`), работе и шагу; пропуск переиспользованных; хеш записи шага из `pipeline.lock.yml`
- [ ] 2.2 `optimize/rules.ts`: `chain`, `polling`, `prefetch`, `tool_scope`, `cache_rewrite`, `possible_program`; вид предложения; пороги; `rejected_candidates`
- [ ] 2.3 `optimize/report.ts`: `report.md`
- [ ] 2.4 Тесты правил на синтетических трейсах по сценариям спеки

## 3. Команда burnex optimize

- [ ] 3.1 `src/parts/pipeline/commands/optimize.ts` (`[run] [job/step]`, `resolveRun`, поиск каталога шага, переход по `reused_from`), регистрация в `src/parts/cli/rows.ts`
- [ ] 3.2 Тесты команды на журнале поддельного прогона; прошлые прогоны не меняются; эталон справки CLI

## 4. Настройка шага optimize

- [ ] 4.1 Схема и разбор поля (шаг, работа, корень; `true`/`false`/блок `when`/`history`; `optimize: ['agent']` в `BUILTIN_STEP_KIND_KEY_OWNERS`) в `document/{schema,expand,model}.ts`; генерация `schema/pipeline.schema.json`
- [ ] 4.2 Замок: действующее значение только в записи агентского шага; снятие в `forStepHash`; тест «включение не меняет ключи шагов»
- [ ] 4.3 Исполнение: синхронный разбор после последней попытки в `run/exec/agentStep.ts` с `when`; перехват ошибки; переиспользованный шаг не разбирается
- [ ] 4.4 Тесты исполнения на бэкенде `fake`: `when: success` при отказе, отказ разбора не меняет исход

## 5. Документация и проверка

- [ ] 5.1 `docs/pipeline-format.md`: раздел `optimize`; `docs/run-layout.md`: каталог `optimize/`, команда `burnex optimize`
- [ ] 5.2 `npm run check` и `openspec validate agent-session-optimize --strict`
- [ ] 5.3 Живая проверка: `burnex optimize` по реальным прогонам `~/.burnex/runs` (Claude и Codex) — кандидаты осмысленны, `coverage` нераспознанных низкая

## 6. Замер (после слияния)

- [ ] 6.1 Обучающие прогоны `android-reference.yml` с `optimize: true`, разброс базовой линии
- [ ] 6.2 Отбор кандидатов, чек-листы эквивалентности, реализация, 5 пар A/B
