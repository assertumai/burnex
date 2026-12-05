# Burnex

**Агентская разработка — по рельсам.** burnex исполняет YAML-пайплайн шаг за
шагом: порядок работ, проверки, повторы и бюджеты считает движок, решения в
гейтах принимает человек, а Claude, Codex, Cursor или Copilot берут только те
шаги, где без модели не обойтись. Успех прогона значит, что прошли проверки,
которым вы доверяете, а не что агент сказал «готово».

Для кого: разработчик или команда, которые хотят повторяемо поручать агентам
работу — починку, реализацию с ревью, сборку прототипа, ночное обслуживание —
и видеть, что именно агенту дали, что он сделал и сколько это стоило.

📖 **Документация: [assertumai.github.io/burnex](https://assertumai.github.io/burnex/)**

## Первый прогон за пять минут

Нужны `git`, `npm` и Node ≥ 22. Установка (`--ref main` — пока в репозитории
нет релизных тегов):

```bash
curl -fsSL https://raw.githubusercontent.com/assertumai/burnex/main/scripts/install.sh | bash -s -- --ref main
```

Дальше — в корне любого git-репозитория; первые шаги не зовут агента и не
тратят токенов:

```bash
burnex doctor   # окружение: Node, git, конфигурация, какие агентские CLI видны в PATH
burnex init     # burnex.yml и пример работы из командных шагов
burnex lint     # статическая проверка, ничего не запускает
burnex run      # прогон; печатает ход по шагам и что делать дальше
burnex status   # итог по работам и расход; burnex runs — перечень прогонов
burnex up       # витрина в браузере: прогоны, графы, решения, расход
```

Чтобы добавить агентский шаг, нужен установленный и вошедший в аккаунт CLI
агента: Claude Code встроен, остальные подключаются строкой `plugins:` в
конфигурации — `burnex doctor` назовёт её. Подробнее о первом прогоне —
[на сайте](https://assertumai.github.io/burnex/ru/start/first-run/), об
установке, обновлении и откате — [docs/install.md](docs/install.md).

`burnex help` печатает команды по разделам, `burnex help <команда>` — флаги и
примеры одной команды.

## Что можно построить

Каждый сценарий ниже — шаблон: `burnex init --list-templates` перечисляет их,
`burnex init --template <имя>` разворачивает в проект и печатает команды
запуска.

**Починка до зелёной проверки** (`fix-until-green`). Агент правит код, движок
гоняет проверку и отдаёт её вывод следующему заходу, пока она не позеленеет
или не кончатся заходы и бюджет:

```bash
burnex init --template fix-until-green
burnex run .burnex/pipelines/fix-until-green.yml --input task="почини падающие тесты парсера"
```

**Реализация → ревью → проверка с гейтом человека**
(`implement-review-verify`). Реализация до зелёной проверки, ревью свежим
агентом по схеме, починка находок, финальная проверка — и решение человека в
конце: `burnex decide <прогон>` или кнопка на странице прогона.

**От промпта до веб-продукта или игры** (`web-product`). Из одной строки —
концепция, обсуждение дизайна несколькими агентами, сборка, перевод на
несколько языков, круги QA в настоящем браузере (телефон, планшет, десктоп ×
каждый язык) и приёмка человеком по скриншотам и живому превью:

```bash
burnex init --template web-product
git add -A && git commit -m "burnex: web-product"
burnex run .burnex/pipelines/web-product.yml --input prompt="три в ряд про котиков" --input langs=en,ru
```

Стадии, входы и гейты — [docs/web-product.md](docs/web-product.md).

**Обслуживание по расписанию.** Пайплайн с `triggers.schedule` запускает
демон витрины; о пропусках, отказах и ожидающих решениях сообщают хуки
`notify` ([конфигурация](docs/config.md#уведомления-notify)):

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

Расписание срабатывает, пока поднят `burnex up` и включён сервис триггеров:
`burnex schedule enable`; `burnex schedule` показывает ближайшие и последние
срабатывания.

## Как это выглядит

Claude чинит код, пока `npm test` не станет зелёным; Codex ревьюит дифф по
схеме; человек принимает ([examples/home](examples/home)):

```yaml
version: 1
kind: pipeline
name: fix-review-ship
budget: { tokens: 1M, wallclock: 30m }

jobs:
  fix:
    until: { max_iterations: 3, check: [{ cmd: npm test }] }
    budget: { tokens: 600k }
    steps:
      - id: repair
        agent: claude
        prompt: Почини падающие тесты. Сами тесты не меняй.
        permissions: { mode: acceptEdits }
        expect: [{ changed_only: ["src/**"] }]
  review:
    needs: [fix]
    steps:
      - id: check
        agent: codex
        prompt: Проверь дифф починки — нет ли регрессий и обхода тестов?
        permissions: { mode: read-only }
        output_schema: ./schemas/review.json
        expect: [{ schema: ./schemas/review.json }]
  ship:
    needs: [review]
    steps:
      - id: approve
        decision: { prompt: Принять починку?, outcomes: { approve: continue, deny: reject } }
```

Codex подключается строкой `plugins: [burnex/backends/codex]` в
`~/.burnex/config.yml` (или в `.burnex/config.yml` проекта); без неё
`burnex lint` отклонит пример и сам назовёт эту строку.

## Карта возможностей

| Что | Где описано |
| --- | --- |
| Работы, шаги, зависимости, условия, выражения `in` / `contains()` / `len()` | [формат пайплайна](docs/pipeline-format.md) |
| Контракт шага: `expect`, схемы выхода, `changed_only`, судья | [формат: expect](docs/pipeline-format.md#expect) |
| Повторы: `attempts`, `until`, `loops`; бюджеты токенов, денег и времени | [формат: бюджет](docs/pipeline-format.md#бюджет) |
| Размножение работы: статическая `matrix` | [формат: матрица](docs/pipeline-format.md#матрица-matrix) |
| Выход шага следующему шагу: `${steps.<id>.output.*}` | [формат: выход шага](docs/pipeline-format.md#выход-шага-внутри-работы) |
| Фоновые процессы работы: `services` с пробами готовности | [формат: сервисы](docs/pipeline-format.md#сервисы-services) |
| Расписание `triggers.schedule` | [формат: расписание](docs/pipeline-format.md#расписание-triggersschedule) |
| Решения человека, материалы `show`: скриншоты, документы, HTML, ссылки, дифф | [решения человека](docs/decisions.md) |
| Агенты, модели, уровни моделей, лимиты, уведомления `notify`, `stall_action` | [конфигурация](docs/config.md) |
| Журнал прогона, возобновление, оборванные прогоны, уборка, CLI | [прогон](docs/run-layout.md) |
| Плагины и пакеты | [плагины](docs/plugins.md), [пакеты](docs/packages.md) |
| Готовые примеры, каждый проходит `burnex lint` | [examples/](examples/README.md) |

## Skill для агента

Чтобы агент мог писать, проверять и запускать пайплайны Burnex, выполните в
корне проекта **одну** команду для своего агента.

| Агент | Команда | Каталог установки |
| --- | --- | --- |
| Codex | `burnex skill install --agent codex` | `.agents/skills/burnex/` |
| Cursor | `burnex skill install --agent cursor` | `.cursor/skills/burnex/` |
| Claude Code | `burnex skill install --agent claude` | `.claude/skills/burnex/` |

В каталог ложатся `SKILL.md` — модель пайплайна, правила надёжности, порядок
проверки и разбора прогона — и справочники `references/`. Повторная установка
ничего не перезаписывает: файл с локальными правками останавливает её до
первой записи.

## Статус

Ранний. Пайплайн из нескольких работ с агентскими шагами исполняется целиком.
Объявленную конструкцию `on_fail.analyze` (разбор сбоя командного шага)
формат принимает, но движок пока не исполняет — `burnex lint` предупреждает;
разбор сбоя пишется работой с `needs: all` и `on: failure`. Windows не
проверяется.

Движок развивает сам себя: петля
[`.burnex/pipelines/self-improve.yml`](.burnex/pipelines/self-improve.yml) берёт
улучшение из [очереди](backlog.md), заводит под него OpenSpec-изменение,
реализует до зелёной сборки, ревьюит отдельной сессией и коммитит.

Прежнее имя проекта — Stepcast; прежние имена один выпуск читаются наравне с
новыми — [переход со stepcast](docs/release.md#переход-со-stepcast).

## Дальше

- [Как это работает](https://assertumai.github.io/burnex/ru/start/how-it-works/) и
  [понятия](https://assertumai.github.io/burnex/ru/concepts/pipeline/) — на сайте.
- [Когда прогон пошёл не так](https://assertumai.github.io/burnex/ru/guides/troubleshooting/):
  `doctor`, `status`, `logs`, оборванные прогоны, `resume`.
- Спецификация — в [`docs/`](docs), на сайте это раздел «Справочник».
  Исходники сайта — [`website/`](website).
