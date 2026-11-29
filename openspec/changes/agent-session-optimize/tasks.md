## 1. Трейс

- [ ] 1.1 `transcript.ts`: отметки времени и `request_id` событий Claude, `usage` на запрос
- [ ] 1.2 `transcript.ts`: разбор Codex `thread.*`/`turn.*`/`item.*` в `ToolCallEntry`/`ToolResultEntry`, незнакомое — `raw`
- [ ] 1.3 Схема `schema/optimize-trace.schema.json` (`burnex:optimize-trace`)
- [ ] 1.4 `src/parts/pipeline/optimize/trace.ts`: вызовы, агрегаты, `coverage`, хеши источников, версия CLI
- [ ] 1.5 Тесты разбора на записанных потоках Claude и Codex (обрубок строки, незнакомый тип)

## 2. Свидетели, кандидаты, отчёт

- [ ] 2.1 `optimize/history.ts`: поиск прошлых прогонов по адресу шага, пометка другого определения
- [ ] 2.2 Схема `schema/optimize-candidates.schema.json` (`burnex:optimize-candidates`)
- [ ] 2.3 `optimize/rules.ts`: `chain`, `polling`, `prefetch`, `tool_scope`, `cache_rewrite`, `possible_program`; вид предложения; пороги и `rejected_candidates`
- [ ] 2.4 `optimize/report.ts`: `report.md`
- [ ] 2.5 Тесты правил на синтетических трейсах: сценарии спеки `session-optimize`

## 3. Команда burnex optimize

- [ ] 3.1 `src/parts/pipeline/commands/optimize.ts`, регистрация в `src/parts/cli/rows.ts`; адрес прогона и шага; отказ для не агентского шага
- [ ] 3.2 Тесты команды на журнале поддельного прогона; прошлые прогоны не меняются; эталон справки CLI

## 4. Настройка шага optimize

- [ ] 4.1 Схема и разбор поля `optimize` (шаг, работа, `defaults`; `true`/`false`/блок; отказ для не агентского шага) в `document/{schema,expand}.ts`; генерация `schema/pipeline.schema.json`
- [ ] 4.2 Замок: `optimize` в `pipeline.lock.yml`; исключение из ключа шага; тест «включение не ломает переиспользование»
- [ ] 4.3 Исполнение: фоновый разбор после последней попытки в `run/exec/agentStep.ts`; `when`; граф не ждёт; ожидание в конце прогона с потолком; строка расхода `optimize` в `usage.json`
- [ ] 4.4 Тесты исполнения на бэкенде `fake`: граф не ждёт, отказ разбора не меняет исход, `manual` не разбирает

## 5. Агент propose

- [ ] 5.1 Схема `schema/optimize-proposals.schema.json`; промпт разбора
- [ ] 5.2 Вызов агента выше порога: `strict`, только чтение, `mcp: {}`, `user_mcp: false`, `budget`; запись в `optimize/proposals/`
- [ ] 5.3 Тесты на бэкенде `fake`: ниже порога вызова нет, без `propose` вызова нет

## 6. Захват трафика

- [ ] 6.1 Проверка: принимает ли Claude Code `ANTHROPIC_BASE_URL` с путём `/c/<token>`; иначе токен — заголовком
- [ ] 6.2 Прокси захвата в движке: порт, токены попыток, потоковая пересылка, туннель WebSocket, 404 на чужой токен
- [ ] 6.3 Запись `capture/`: `log.jsonl`, тела, декодирование `content-encoding`, маскировка заголовков и секретов прогона
- [ ] 6.4 Возможность `captureRoute` в `src/parts/pipeline/backend/types.ts`; отказ `lint` и до старта для бэкенда без неё
- [ ] 6.5 `captureRoute` адаптеров `claude` и `codex`
- [ ] 6.6 Тесты прокси на локальном фейковом upstream: прозрачность тела, потоковость, маскировка, 404; соседний шаг без захвата
- [ ] 6.7 Разбор захвата: части запроса Claude и Codex, `cache_rewrite` с изменившейся частью, `usage.attribution`, программы `exec`
- [ ] 6.8 Живая проверка на подписке: шаг Claude и шаг Codex с `capture: true`; эквивалентность с прогоном без захвата

## 7. Витрина

- [ ] 7.1 Маршрут демона: `optimize/` шага (отчёт, кандидаты, заготовки)
- [ ] 7.2 Вкладка «Оптимизация» в карточке агентского шага

## 8. Документация и проверка

- [ ] 8.1 `docs/pipeline-format.md`: раздел `optimize`; `docs/run-layout.md`: `optimize/`, `capture/`; справка `burnex optimize`
- [ ] 8.2 `npm run check` и `openspec validate agent-session-optimize --strict`

## 9. Замер (после слияния)

- [ ] 9.1 Обучающие прогоны `android-reference.yml` с `optimize: { when: manual }`, разброс базовой линии
- [ ] 9.2 Разбор, отбор кандидатов, чек-листы эквивалентности, реализация, 5 пар A/B
