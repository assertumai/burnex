## 1. Проверки до кода

- [ ] 1.1 Принимает ли Claude Code `ANTHROPIC_BASE_URL` с путём `/c/<token>`; иначе — токен заголовком
- [ ] 1.2 Почему вход Codex через собственный провайдер меньше: сравнить тела запросов с прогоном по умолчанию

## 2. Прокси и запись

- [ ] 2.1 `src/parts/pipeline/optimize/capture/proxy.ts`: порт, токены попыток, потоковая пересылка, туннель WebSocket, 404 на чужой токен
- [ ] 2.2 Запись `capture/`, `capture.<n>/`: `log.jsonl`, тела, декодирование, маскировка заголовков, секретов прогона и значений авторизации в телах
- [ ] 2.3 Тесты на локальном фейковом upstream: прозрачность тела, потоковость, маскировка, 404

## 3. Поле и адаптеры

- [ ] 3.1 Ключ `capture` в блоке `optimize`; `lint` и отказ до старта для бэкенда без `captureRoute`; не в ключе шага
- [ ] 3.2 `AgentInvocation.captureBase`, `capabilities.captureRoute`, экспорт в `surface.ts`
- [ ] 3.3 Адаптер `claude`: upstream из действующего `ANTHROPIC_BASE_URL`, значение захвата последним
- [ ] 3.4 Адаптер `codex`: model provider в `exec` и `exec resume`
- [ ] 3.5 Тест: соседний шаг без захвата запускается как прежде

## 4. Разбор захвата

- [ ] 4.1 Части запроса Claude (`tools`, `system`, `messages`, `cache_control`) и Codex (`additional_tools`, сообщения, `prompt_cache_key`)
- [ ] 4.2 `cache_rewrite` с изменившейся частью; `usage.attribution`; программы `exec`
- [ ] 4.3 Тесты на вычищенном захвате эксперимента 2026-11-29

## 5. Проверка

- [ ] 5.1 Живая проверка на подписке: шаг Claude и шаг Codex с `capture: true`; эквивалентность с прогоном без захвата
- [ ] 5.2 `docs/run-layout.md`; `npm run check`; `openspec validate model-traffic-capture --strict`
