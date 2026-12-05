## burnex — было / стало

- Главная перестала быть оглавлением разделов: теперь это сводка «что ждёт меня, что идёт, что упало, сколько потрачено» со ссылками прямо в прогоны.
- Страница прогона открывается на сути: у сбоя — плашка с кодом выхода, хвостом stderr и кнопкой «Resume from build»; у агента — читаемая расшифровка по ходам; у ожидания — сам вопрос с вариантами ответа.
- Прогон, чей процесс убит, больше не висит «running» вечно: новая сборка помечает его «Interrupted» и предлагает продолжить с места обрыва.
- Запуск пайплайна показывает типы входов: обязательное поле отмечено, bool стал флажком, значения по умолчанию подставлены.
- Появились общие для всей витрины вещи: поиск и команды по ⌘K, справка по клавишам, настройки темы; боковое меню свёрнуто по группам.
- CLI: краткая справка вместо 120-строчного перечня, подсказки при опечатках, все ошибки lint за раз с номерами строк, новые команды runs и doctor.

<sub>Обе сборки подняты локально на одинаковых данных: одни и те же проекты web и docs-site, одни и те же файлы пайплайнов, прогоны записаны CLI своей сборки (журналы разных версий несовместимы). Вместо настоящего агента — поддельный claude с заранее записанным потоком. Окно 1440×900 или 390×844, длинные страницы сняты целиком, тема задана через prefers-color-scheme. Клик по снимку открывает его в полный размер.</sub>

### Главная

Было: описание продукта, шесть счётчиков и 19 карточек-ссылок на разделы; живые прогоны видны только числом. Стало: четыре плитки (ждёт решения, идёт, упало, потрачено) и под ними сами прогоны — вопрос с кнопкой «Decide», идущий nightly-index с таймером, два последних сбоя с причиной в одну строку. Страница помещается в один экран вместо 1745 px.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/home-1440-dark.png"><img src="before/home-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/home-1440-dark.png"><img src="after/home-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Главная, светлая тема

Та же главная в светлой теме. Светлая тема была и раньше; изменился состав страницы, палитра осталась тёплой и спокойной, акцент — только на плитке «Needs you».

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/home-1440-light.png"><img src="before/home-1440-light.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/home-1440-light.png"><img src="after/home-1440-light.png" width="400" alt="Стало"></a></td>
</tr></table>

### Главная на телефоне

Было: страница высотой 3300 px из текста и карточек, навигация — горизонтальная лента вверху. Стало: около 1100 px, сверху меню-гамбургер со счётчиком ожидающих решений и кнопка поиска, плитки в две колонки и те же три списка, что на десктопе.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/home-390-dark.png"><img src="before/home-390-dark.png" width="190" alt="Было"></a></td>
<td valign="top"><a href="after/home-390-dark.png"><img src="after/home-390-dark.png" width="190" alt="Стало"></a></td>
</tr></table>

### Список прогонов

Было: убитый nightly-index и ожидающий решения release-gate показаны одинаково — «running», столбцы Description и Result пустые, даты абсолютные. Стало: вверху быстрые фильтры (All / Needs you / Running / Failed) и поиск, ожидающий решения прогон закреплён первым и подсвечен, у каждого статуса — где он остановился (at approve, index, build › test), даты относительные.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/runs-1440-dark.png"><img src="before/runs-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/runs-1440-dark.png"><img src="after/runs-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Список прогонов на телефоне

Было: та же широкая таблица, обрезанная справа, — видны только проект, имя и статус. Стало: таблица на телефоне превращается в карточки, в каждой — статус, место остановки, длительность, стоимость и токены.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/runs-390-dark.png"><img src="before/runs-390-dark.png" width="190" alt="Было"></a></td>
<td valign="top"><a href="after/runs-390-dark.png"><img src="after/runs-390-dark.png" width="190" alt="Стало"></a></td>
</tr></table>

### Страница прогона — сбой

Было: прогон открывается на первой, успешной работе prep; чтобы увидеть ошибку, нужно самому найти build и раскрыть «step output». Стало: сверху плашка «Exited with code 2 in build › test» с двумя последними строками stderr и кнопками «Resume from build» и «Copy CLI command», ниже сразу выбрана упавшая работа и шаг, stderr открыт; в шапке — расход бюджета токенов и времени.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-failed-1440-dark.png"><img src="before/run-failed-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-failed-1440-dark.png"><img src="after/run-failed-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Сбой: прежняя страница после двух кликов · *не строго сравнимо*

Чтобы сравнение было честным: слева прежняя страница после клика по работе build и раскрытия вывода шага test — та же информация там есть, но без сводки и без кнопки продолжения конкретно с build. Справа — новая страница без единого клика (тот же снимок, что в паре выше).

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-failed-detail-1440-dark.png"><img src="before/run-failed-detail-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-failed-detail-1440-dark.png"><img src="after/run-failed-detail-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Страница прогона — сбой, светлая тема

То же в светлой теме: красная плашка сбоя читается и на светлом фоне, остальная страница остаётся нейтральной.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-failed-1440-light.png"><img src="before/run-failed-1440-light.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-failed-1440-light.png"><img src="after/run-failed-1440-light.png" width="400" alt="Стало"></a></td>
</tr></table>

### Страница прогона — сбой на телефоне

Было: на телефоне видно ту же успешную работу prep, граф обрезан. Стало: первым экраном — причина сбоя и кнопка продолжения; граф работ на телефоне превращается в список уровней сверху вниз и больше не прокручивается вбок, длинные строки stderr переносятся, а не обрезаются.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-failed-390-dark.png"><img src="before/run-failed-390-dark.png" width="190" alt="Было"></a></td>
<td valign="top"><a href="after/run-failed-390-dark.png"><img src="after/run-failed-390-dark.png" width="190" alt="Стало"></a></td>
</tr></table>

### Прогон с агентом — расшифровка · *не строго сравнимо*

Обе стороны раскрыты до шага write (слева — кликом по «step output», справа — адресом ?job=research&step=write). Было: сырой поток — markdown звёздочками, вызовы инструментов пустыми заголовками Read/Bash/Grep с «input/outcome», а в строке шага «total 0 tokens» при 9.2k у работы. Стало: три хода с номерами, markdown отрисован, инструменты одной строкой с аргументами (Read ×2 README.md, src/index.ts), результат отдельным блоком, переключатель Summary / Normal / Everything.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-agent-1440-dark.png"><img src="before/run-agent-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-agent-1440-dark.png"><img src="after/run-agent-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Решение человека — страница прогона

Было: прогон помечен «running», открыта уже выполненная работа check, о том, что он ждёт человека, страница не говорит. Стало: «Needs input» в заголовке, сверху карточка с вопросом «Publish release 2.4.0 to npm?», двумя исходами с пояснением последствий (Reject требует причину) и кнопкой «Submit decision»; в графе gate помечен как ожидающий.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-gate-1440-dark.png"><img src="before/run-gate-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-gate-1440-dark.png"><img src="after/run-gate-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Решение человека на телефоне

Было: на телефоне то же «running» и работа check. Стало: решение можно принять с телефона — вопрос, оба исхода и кнопка отправки занимают первый экран.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-gate-390-dark.png"><img src="before/run-gate-390-dark.png" width="190" alt="Было"></a></td>
<td valign="top"><a href="after/run-gate-390-dark.png"><img src="after/run-gate-390-dark.png" width="190" alt="Стало"></a></td>
</tr></table>

### Решение с выбором из вариантов · *новое*

Новое. Агенты предложили три концепции, человек выбирает одну карточкой и нажимает «Submit: Строить — Moss Garden»; выбранный вариант со всеми полями уходит следующим шагам пайплайна. Пока вариант не выбран, кнопка неактивна.

<a href="after/gate-choices-1440-dark.png"><img src="after/gate-choices-1440-dark.png" width="620" alt="Стало"></a>

### Идущий прогон

Было: открыта завершённая работа fetch, живой вывод идущего шага не виден без кликов. Стало: выбрана идущая работа index и шаг scan, вывод stdout обновляется вживую с номерами строк и поиском, сверху полоса «index › scan … No output for 14m 46s», в шапке — расход времени из бюджета и кнопка «Cancel run».

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-live-1440-dark.png"><img src="before/run-live-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-live-1440-dark.png"><img src="after/run-live-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Оборванный прогон (kill -9 процесса движка)

Одинаковый сценарий с обеих сторон: процесс движка убит kill -9 на шаге scan. Было: прогон навсегда остаётся «running», и в списке, и на главной («3 running»). Стало: «Interrupted — the engine process stopped», пояснение, что ничего не исполняется, кнопка «Resume from index» и вывод шага до обрыва. Заметка: длительность показана как 3s, хотя процесс жил около 12 секунд.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/run-interrupted-1440-dark.png"><img src="before/run-interrupted-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/run-interrupted-1440-dark.png"><img src="after/run-interrupted-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Экран решений

Было: строка таблицы с хешем проекта вместо имени, кнопки исходов без пояснений, срок «—». Стало: карточка с вопросом, проектом по имени, временем ожидания и тем же выбором исхода с последствиями, что на странице прогона; сверху счётчик «1 decision is waiting».

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/decisions-1440-dark.png"><img src="before/decisions-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/decisions-1440-dark.png"><img src="after/decisions-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Пайплайны

Было: у каждого пайплайна развёрнута форма выбора агента (agent / tier / model / effort, Apply / Clear) — страница длиной 2600 px. Стало: форма свёрнута в строку «Agent selection: as the pipeline declares», у каждой карточки кнопка «Run…» и копирование CLI-команды, есть типичная длительность и стоимость, статус последнего прогона в новых значках.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/pipelines-1440-dark.png"><img src="before/pipelines-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/pipelines-1440-dark.png"><img src="after/pipelines-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Запуск пайплайна со входами

Пайплайн deploy-preview: branch — string, обязательный; dry_run — bool, по умолчанию true; replicas — int, по умолчанию 2. Было: три одинаковых пустых текстовых поля «Input …», ни типа, ни обязательности, ни значений по умолчанию. Стало: «Branch required», флажок «Dry run» уже отмечен, в «Replicas» подставлено 2 с пометкой default; env, shadow и агент убраны в «Advanced», внизу бюджет 15m и «Copy as CLI command».

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/launch-1440-dark.png"><img src="before/launch-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/launch-1440-dark.png"><img src="after/launch-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Запуск пайплайна на телефоне

Тот же диалог на экране 390×844. Было: диалог длиннее экрана, на первом экране — список пайплайнов и пустые поля, кнопка Start далеко внизу. Стало: проект и пайплайн выбираются двумя компактными списками, сразу под ними — обязательное поле Branch, флажок Dry run и кнопка «Run»; всё помещается в один экран.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/launch-390-dark.png"><img src="before/launch-390-dark.png" width="190" alt="Было"></a></td>
<td valign="top"><a href="after/launch-390-dark.png"><img src="after/launch-390-dark.png" width="190" alt="Стало"></a></td>
</tr></table>

### Расписание

Было: таблица выражений cron с колонкой «burnex.yml», плашка «No trigger service» без действия. Стало: строка — пайплайн по имени, выражение и пояснение пояса «(machine)», «in 22h» рядом с датой, кнопки «Pause» и «Run now», а выключенный сервис расписаний включается кнопкой «Turn on schedules» прямо с этой страницы.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/schedule-1440-dark.png"><img src="before/schedule-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/schedule-1440-dark.png"><img src="after/schedule-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Настройки агентов

Содержимое то же (вкладки Default / Profiles / Backends / Tiers / Policy). Стало: поля сужены до читаемой ширины вместо растянутых на весь экран, путь к файлу конфигурации ушёл вниз к кнопкам «Discard» / «Save changes», пояснения короче.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/agents-1440-dark.png"><img src="before/agents-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/agents-1440-dark.png"><img src="after/agents-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Система

Было: красная плашка «Install method is not known» с длинным русским текстом посреди английского интерфейса, тот же текст повторён в блоке Update. Стало: четыре плитки состояния (Engine, Daemon, Autostart, Updates), способ установки определён как «checkout (inferred from the engine path)», длинные пути обрезаны многоточием. Статус «unparsed» у моделей claude на обеих сторонах вызван поддельным CLI, а не витриной.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/system-1440-dark.png"><img src="before/system-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/system-1440-dark.png"><img src="after/system-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Проекты

Было: «No projects added yet» и кнопка «Add project» — проекты, у которых уже есть прогоны, не перечислены. Стало: поле пути и «Choose folder…», а ниже таблица «Projects with runs» — web (5 прогонов) и docs-site (1) с кнопкой «Add» у каждого.

<table><tr><th>Было</th><th>Стало</th></tr><tr>
<td valign="top"><a href="before/projects-1440-dark.png"><img src="before/projects-1440-dark.png" width="400" alt="Было"></a></td>
<td valign="top"><a href="after/projects-1440-dark.png"><img src="after/projects-1440-dark.png" width="400" alt="Стало"></a></td>
</tr></table>

### Командная палитра ⌘K · *новое*

Новое. ⌘K открывает поиск по экранам, прогонам, пайплайнам и действиям: первым идёт ожидающее решение, затем «New run» и переходы с двухбуквенными сочетаниями (g h, g r…).

<a href="after/palette-1440-dark.png"><img src="after/palette-1440-dark.png" width="620" alt="Стало"></a>

### Справка по клавишам · *новое*

Новое. Клавиша «?» показывает все сочетания: ⌘K, Esc и «g, затем буква» для каждого пункта меню. Буква берётся из названия пункта: Runs — g r, Agents — g a, Decisions — g d.

<a href="after/shortcuts-1440-dark.png"><img src="after/shortcuts-1440-dark.png" width="620" alt="Стало"></a>

### Настройки витрины · *новое*

Новое. Кнопка-шестерёнка внизу меню: тема System / Light / Dark, уведомления рабочего стола о решениях и сбоях, ссылка на справку по клавишам. Раньше тема следовала только системной.

<a href="after/preferences-1440-dark.png"><img src="after/preferences-1440-dark.png" width="620" alt="Стало"></a>

## Командная строка

Команды выполнены обеими сборками в одном каталоге проекта web, у каждой — свой поддельный HOME. Вывод без цвета. Строки «ExperimentalWarning: SQLite» в старом выводе — настоящий вывод прежней сборки на этой версии Node; в новой их нет. Очень длинный старый перечень команд обрезан до первых 24 строк (отмечено в конце блока).

<details><summary><b>burnex (без аргументов)</b></summary>

Было: «ошибка: Не указана команда» и полный перечень всех команд со всеми флагами (около 120 строк), код выхода 2. Стало: краткая справка, сгруппированная по задачам, код 0.

**Было**

```text
$ burnex 
(node:97105) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Не указана команда
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex 
burnex — движок пайплайнов для разработки с ИИ-агентами

Использование: burnex <команда> [аргументы] [флаги]

Начало работы:
  init  создать burnex.yml с примером работы или пайплайн по шаблону
  lint  статически проверить пайплайн, ничего не запуская
  run   выполнить пайплайн

Наблюдение:
  status    показать состояние прогона
  runs      перечислить последние прогоны проекта
  logs      показать логи прогона или шага
  usage     показать расход прогона по работам, шагам и попыткам
  diff      сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  up        поднять витрину: наблюдение за всеми прогонами в браузере
  down      остановить витрину
  schedule  расписания: ближайшие и последние срабатывания, пауза

Продолжение прогона:
  resume  возобновить прогон, переиспользовав шаги с совпавшим ключом
  decide  принять решение по ожиданию прогона
  apply   наложить результат изолированного прогона на текущее дерево
  cancel  остановить идущий прогон

Проект и окружение:
  doctor      проверить окружение: Node, git, конфигурация, агентские CLI, демон
  config      показать действующую конфигурацию и происхождение каждого значения
  context     показать состав и размер контекста шага без запуска пайплайна
  plugins     показать подключённые плагины, их вклады и состояние
  package     пакеты пользователя: перечень со статусом и заготовка нового
  schema      записать JSON Schema документов проекта в .burnex/schema/
  widgets     показать виджеты проекта и их импорты
  gc          уборка прогонов и записей расхода; без флагов — только отчёт
  update      обновить движок тем способом, каким он поставлен
  skill       установить skill Burnex для агента в текущий проект
  completion  сценарий автодополнения для bash или zsh

Служебные (их вызывают шаги пайплайнов и сценарии):
  propose, backlog, knowledge, data, render, merge-lanes, assert-clean, project, migrate-stepcast

Справка по команде:  burnex help <команда>   или   burnex <команда> --help
Все команды и флаги: burnex help --all
Версия:              burnex --version
[exit 0]
```

</details>

<details><summary><b>burnex help</b></summary>

Было: команды help не существовало — тот же ответ, что без аргументов. Стало: та же краткая справка; полный перечень — по burnex help --all.

**Было**

```text
$ burnex help
(node:97119) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Не указана команда
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex help
burnex — движок пайплайнов для разработки с ИИ-агентами

Использование: burnex <команда> [аргументы] [флаги]

Начало работы:
  init  создать burnex.yml с примером работы или пайплайн по шаблону
  lint  статически проверить пайплайн, ничего не запуская
  run   выполнить пайплайн

Наблюдение:
  status    показать состояние прогона
  runs      перечислить последние прогоны проекта
  logs      показать логи прогона или шага
  usage     показать расход прогона по работам, шагам и попыткам
  diff      сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  up        поднять витрину: наблюдение за всеми прогонами в браузере
  down      остановить витрину
  schedule  расписания: ближайшие и последние срабатывания, пауза

Продолжение прогона:
  resume  возобновить прогон, переиспользовав шаги с совпавшим ключом
  decide  принять решение по ожиданию прогона
  apply   наложить результат изолированного прогона на текущее дерево
  cancel  остановить идущий прогон

Проект и окружение:
  doctor      проверить окружение: Node, git, конфигурация, агентские CLI, демон
  config      показать действующую конфигурацию и происхождение каждого значения
  context     показать состав и размер контекста шага без запуска пайплайна
  plugins     показать подключённые плагины, их вклады и состояние
  package     пакеты пользователя: перечень со статусом и заготовка нового
  schema      записать JSON Schema документов проекта в .burnex/schema/
  widgets     показать виджеты проекта и их импорты
  gc          уборка прогонов и записей расхода; без флагов — только отчёт
  update      обновить движок тем способом, каким он поставлен
  skill       установить skill Burnex для агента в текущий проект
  completion  сценарий автодополнения для bash или zsh

Служебные (их вызывают шаги пайплайнов и сценарии):
  propose, backlog, knowledge, data, render, merge-lanes, assert-clean, project, migrate-stepcast

Справка по команде:  burnex help <команда>   или   burnex <команда> --help
Все команды и флаги: burnex help --all
Версия:              burnex --version
[exit 0]
```

</details>

<details><summary><b>burnex --version</b></summary>

Было: «Неизвестная команда: --version» и полный перечень. Стало: одна строка с версией, способом установки и коммитом.

**Было**

```text
$ burnex --version
(node:97121) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Неизвестная команда: --version
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex --version
burnex 0.0.0 (чекаут ~/burnex, коммит 0d30a91)
[exit 0]
```

</details>

<details><summary><b>burnex stats (опечатка)</b></summary>

Было: «Неизвестная команда» и полный перечень. Стало: «Возможно, вы имели в виду: status» и ссылка на справку.

**Было**

```text
$ burnex stats
(node:97129) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Неизвестная команда: stats
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex stats
ошибка: Неизвестная команда: stats
  Возможно, вы имели в виду: status
  Перечень команд: burnex help
[exit 2]
```

</details>

<details><summary><b>burnex lint (два неизвестных ключа)</b></summary>

Было: найдена только первая ошибка, без номера строки. Стало: обе ошибки с позицией в файле (8:5, 12:9), подсказка правильного ключа и итог «ошибок 2».

**Было**

```text
$ burnex lint ../lint/typos.yml
(node:97133) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Документ не соответствует схеме: неизвестный ключ descripton
  где: ~/projects/lint/typos.yml: jobs.build
  Сверьтесь с docs/pipeline-format.md
[exit 2]
```

**Стало**

```text
$ burnex lint ../lint/typos.yml
ошибка: Документ не соответствует схеме: неизвестный ключ descripton
  где: ~/projects/lint/typos.yml:8:5: jobs.build
  Возможно, имелось в виду «description»
ошибка: Документ не соответствует схеме: неизвестный ключ timout
  где: ~/projects/lint/typos.yml:12:9: jobs.build.steps.0
  Возможно, имелось в виду «timeout». Справочник: https://assertumai.github.io/burnex/ru/reference/pipeline-format/
../lint/typos.yml: ошибок 2, предупреждений 0
[exit 2]
```

</details>

<details><summary><b>burnex status упавшего прогона</b></summary>

Вывод почти не изменился; ушли только служебные предупреждения Node.

**Было**

```text
$ burnex status --run ed1cb6
(node:97135) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
прогон ed1cb6  build-and-test  отказ
каталог: ~/.burnex/runs/1a354179159c/2026-12-05T03-39-57Z-ed1cb6
движок: ~/burnex → ~/burnex/dist/src/bin.js
  prep     успех
  build    отказ      шаг test, попытка 1: код возврата 2 вместо 0
  publish  пропущена  on: success, зависимость завершилась отказом
расход: 0 из 50k токенов, $0.0000 из —, 4s
продолжить: burnex resume ed1cb6 --from build
[exit 1]
```

**Стало**

```text
$ burnex status --run 513cf0
прогон 513cf0  build-and-test  отказ
каталог: ~/.burnex/runs/1a354179159c/2026-12-05T03-41-02Z-513cf0
движок: ~/burnex → ~/burnex/dist/src/bin.js
  prep     успех
  build    отказ      шаг test, попытка 1: код возврата 2 вместо 0
  publish  пропущена  on: success, зависимость завершилась отказом
расход: 0 из 50k токенов, $0.0000 из —, 5s
продолжить: burnex resume 513cf0 --from build
[exit 1]
```

</details>

<details><summary><b>burnex runs</b></summary>

Было: такой команды не было. Стало: таблица последних прогонов проекта со статусом, длительностью и ценой и подсказкой, как продолжить оборванный. Второй блок снят уже после доработки (на примере examples/decision): прогон, стоящий на вопросе к человеку, называется «ждёт решения», а длительность печатается как 1h 2m, а не 3747s.

**Было**

```text
$ burnex runs
(node:97137) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Неизвестная команда: runs
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex runs
прогон  пайплайн        состояние  начат             длительность  цена
bed927  nightly-index   идёт       2026-12-05 06:15  1738s         $0.0000
a49e4c  nightly-index   оборван    2026-12-05 05:56  3s            $0.0000
b2ab6b  release-gate    идёт       2026-12-05 05:41  3747s         $0.0000
63abd5  design-note     успех      2026-12-05 05:41  4s            $0.0412
513cf0  build-and-test  отказ      2026-12-05 05:41  5s            $0.0000
продолжить оборванный a49e4c: burnex resume a49e4c --from index
подробности прогона: burnex status <прогон>
[exit 0]

$ burnex runs        # после доработки, пример examples/decision
прогон  пайплайн       состояние     начат             длительность  цена
6e89a0  decision-gate  ждёт решения  2026-12-05 06:57  3s            $0.0000
ответить на вопрос 6e89a0: burnex decide 6e89a0
подробности прогона: burnex status <прогон>
[exit 0]
```

</details>

<details><summary><b>burnex doctor</b></summary>

Было: такой команды не было. Стало: проверка движка, Node, git, конфигурации, агентских CLI и демона. После съёмки исправлено: doctor видит и демон, запущенный как burnex up --foreground.

**Было**

```text
$ burnex doctor
(node:97151) ExperimentalWarning: SQLite is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
ошибка: Неизвестная команда: doctor
    burnex run <pipeline> — выполнить пайплайн
      --input — значение входа пайплайна: --input имя=значение
      --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
      --dry-run — только проверить, не запуская работы
      --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
      --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
      --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
      --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
      --catchup — прогон — догон пропущенного момента (только с --scheduled)
      --quiet — не печатать ход прогона
  burnex resume <run> — возобновить прогон, переиспользовав шаги с совпавшим ключом
      --from — начать заново с работы или шага: --from job[/step]
      --set — переопределить вход: --set имя=значение
      --dry-run — показать план, ничего не исполняя
  burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
  burnex decide <run> <outcome> — принять решение по ожиданию прогона: burnex decide <run> <исход>
      --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
      --reason — причина отклонения — обязательна для исхода с эффектом reject
      --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
  burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
… ещё 97 строк того же перечня команд (всего 121)
```

**Стало**

```text
$ burnex doctor
Движок:
  ✓ burnex 0.0.0 (чекаут ~/burnex, коммит 0d30a91)
  ✓ Node.js 25.2.1 (нужен ^22.13.0 || >=23.4.0)
  ✓ git version 2.50.1 (Apple Git-155) (/usr/bin/git)

Конфигурация и проект:
  ✓ конфигурация home: ~/.burnex/config.yml
  ✓ конфигурация проекта: ~/projects/web/.burnex/config.yml — файла нет, действуют умолчания
  ✓ каталог прогонов: ~/.burnex/runs
  ✓ пайплайн по умолчанию: ~/projects/web/burnex.yml

Агенты:
  ✓ claude — 2.1.0 (Claude Code) (~/bin/claude)
  · codex — не установлен (команда codex)
  · cursor-agent — не установлен (команда cursor-agent)
  · copilot — не установлен (команда copilot)
  · antigravity — не установлен (команда agy)

Витрина:
  · демон витрины не запущен
      Поднять: burnex up

итог: всё в порядке
[exit 0]
```

</details>

## Чего не было раньше

- Командная палитра ⌘K с поиском по экранам, прогонам, пайплайнам и действиям.
- Справка по клавишам «?» и переходы «g, затем буква».
- Настройки витрины: выбор темы и уведомления рабочего стола.
- Статус Interrupted для прогона, чей процесс движка умер, с кнопкой продолжения.
- Сводка сбоя на странице прогона (код выхода, хвост stderr, Resume from …).
- Принятие решения прямо на странице прогона и на главной.
- Быстрые фильтры и поиск в списке прогонов, карточки прогонов на телефоне.
- Кнопка «Run again» на странице прогона и «Run…» на карточке пайплайна; «Copy as CLI command» в диалоге запуска.
- Включение расписаний и «Run now» со страницы Schedule.
- CLI: burnex runs, burnex doctor, burnex help, burnex --version, подсказки при опечатках.
- Решение с выбором одного варианта из нескольких (decision.choices), в витрине и в burnex decide --choice.
- Слияние параллельных деревьев внутри прогона (шаг merge_trees) — локализация по языкам идёт одновременно.
- Номер прохода цикла в шагах (${loop.iteration}) и итоги прошлого прохода в подсказке агенту.
- Отмена прогона: burnex cancel и кнопка на странице прогона.
