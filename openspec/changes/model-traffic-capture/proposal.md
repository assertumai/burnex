## Why

> 2026-12-22: блок `optimize` и разбор сессии, на которых построено это
> изменение, удалены до слияния (`optimize-implement`, design.md, раздел 0).
> До реализации изменение нужно пересмотреть: где объявлять `capture` и кто
> читает захват.

Разбор сессии агентского шага (`agent-session-optimize`) строится из
`stdout.log`. Этого мало для двух вопросов. Эксперимент 2026-11-29 с
прозрачным прокси для обоих бэкендов на подписке:

- **Claude.** Внутри одной сессии второй запрос перезаписал весь кеш
  (62 713 токенов записи, 0 чтения): подключились восемь инструментов
  коннектора claude.ai. `stream-json` показывает факт перезаписи, но не
  причину — состав префикса в потоке не виден.
- **Codex.** У Codex 0.171 есть встроенный code mode: инструмент `exec` с
  JS-программой. В `--json` одна программа видна несколькими
  `command_execution`. Ответ `/codex/responses` несёт `usage.attribution`
  по элементам входа, а `--json` — только итог хода.

Оба бэкенда работают через локальный прокси: Claude — через
`ANTHROPIC_BASE_URL`, Codex — через собственный model provider с
`requires_openai_auth = true` (`OPENAI_BASE_URL` при входе через ChatGPT
игнорируется, `chatgpt_base_url` требует HTTPS).

## What Changes

- **Ключ `capture` в блоке `optimize` агентского шага.** При `true` движок
  поднимает локальный журналирующий прокси и направляет через него вызовы
  модели только этого шага; через прокси не идут токены и данные остальных
  шагов.
- **Поле вызова `captureBase` и возможность адаптера `captureRoute`.**
  Адаптер сам решает, как направить агента на прокси: `claude` — окружением,
  `codex` — аргументами внутри `exec`. Upstream Claude берётся из действующего
  `ANTHROPIC_BASE_URL`, чтобы не увести трафик мимо пользовательского шлюза.
- **Каталог `capture/` (`capture.<n>/` для попытки `n`)** с журналом запросов
  и телами, с маскировкой заголовков авторизации и секретов прогона.
- **Разбор захвата** в `optimize`: причина `cache_rewrite` по изменившейся
  части префикса, `usage.attribution` Codex, программы `exec`.

## Capabilities

### New Capabilities

- `model-traffic-capture`: прокси захвата, маршрут адаптеров, формат и
  маскировка захвата, разбор захвата.

### Modified Capabilities

<!-- `session-optimize` ещё не в main: ключ `capture` и разбор захвата
     описаны здесь как добавка к блоку `optimize`. -->

## Impact

- Зависит от `agent-session-optimize` (блок `optimize`, трейс, правила).
- `src/parts/pipeline/optimize/capture/` — прокси и разбор;
  `AgentInvocation.captureBase` и `capabilities.captureRoute` в
  `src/parts/pipeline/backend/types.ts` и `surface.ts`; адаптеры `claude`,
  `codex`; разбор и `lint` поля.
- `docs/run-layout.md`: каталог `capture/`.
