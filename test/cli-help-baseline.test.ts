import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import type { CliIo } from '../src/kernel/cli/args.js';
import { run as runCli } from '../src/parts/cli/main.js';
import { COMMAND_ROWS } from '../src/parts/cli/rows.js';
import { ExitCode, type ExitCodeValue } from '../src/kernel/errors.js';
import { fileURLToPath } from 'node:url';
import { makeProject, withHome, type Project } from './helpers.js';

/**
 * Эталон дословного текста справки и отказов разбора аргументов. Справка
 * строится из таблицы команд: правка описания, раздела или флага меняет её, и
 * этот тест правится вместе с ней — намеренно. Полный перечень
 * (`burnex help --all`) хранит порядок команд и описания, снятые до переезда
 * команд в строки дерева (`cli-commands-as-rows`); новые команды дописаны в
 * конец.
 */

interface Outcome {
  readonly code: ExitCodeValue;
  readonly stdout: string;
  readonly stderr: string;
}

async function cli(project: Project, argv: readonly string[]): Promise<Outcome> {
  const stdout: string[] = [];
  const stderr: string[] = [];
  const io: CliIo = {
    out: (line) => stdout.push(line),
    err: (line) => stderr.push(line),
    cwd: project.root,
  };
  const code = await withHome(project.home, () => runCli(argv, io));
  return { code, stdout: stdout.join('\n'), stderr: stderr.join('\n') };
}

const OVERVIEW = `burnex — движок пайплайнов для разработки с ИИ-агентами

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
Версия:              burnex --version`;

const HELP_ALL = `burnex run [pipeline] — выполнить пайплайн
    --input — значение входа пайплайна: --input имя=значение; у входа type: text — --input имя=@файл
    --inputs — показать входы пайплайна и пример команды, не запуская
    --env — переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
    --dry-run — только проверить, не запуская работы
    --shadow — исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
    --agent — профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
    --scheduled — пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
    --schedule-entry — номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
    --catchup — прогон — догон пропущенного момента (только с --scheduled)
    --quiet — не печатать ход прогона
burnex resume [run] — возобновить прогон, переиспользовав шаги с совпавшим ключом
    --from — начать заново с работы или шага: --from job[/step]
    --set — переопределить вход: --set имя=значение
    --dry-run — показать план, ничего не исполняя
burnex diff <run-a> <run-b> — сравнить два прогона по ключам шагов, промптам, контексту и деревьям
burnex decide <run> [outcome] — принять решение по ожиданию прогона: burnex decide <run> <исход>; без исхода — показать, о чём спрашивают
    --show — показать ожидание — вопрос, исходы, срок и материалы, — ничего не решая
    --step — адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях
    --reason — комментарий к решению, доступный работам ниже как output.reason — обязателен для исхода с эффектом reject
    --from — точка перезапуска job[/step] — обязательна для исхода с эффектом restart
    --choice — id выбранного варианта — обязателен для исхода с эффектом continue, если шаг предлагает choices
burnex propose <target> — предложить правку файла кабинета проекта: burnex propose <цель> --from <файл> — единственный писатель очереди
    --from — файл с содержимым предложения — без него читается стандартный ввод
    --reason — причина предложения, необязательна
burnex widgets — печатать состав виджетов проекта: имя, файл, голые импорты и неразрешимые по действующей таблице
    --json — печатать тот же состав машинным JSON
burnex apply [run] — наложить результат изолированного прогона на текущее дерево
    --job — наложить только результат этой работы
    --lane — наложить только результат этой дорожки, одним диффом
    --force — снять отказ в повторном наложении дорожки, чей записанный исход — «сведена»
burnex lint [pipeline] — статически проверить пайплайн, ничего не запуская
    --input — значение входа пайплайна: --input имя=значение
    --json — печатать диагностики машинным JSON: pipeline, ok, errors, warnings, diagnostics
burnex status [run] — показать состояние прогона
    --run — идентификатор прогона, по умолчанию последний — то же, что позиционный аргумент
    --explain — объяснить по каждому шагу, будет ли он переиспользован при возобновлении
    --json — печатать состояние машинным JSON: прогон, работы с причинами отказа, расход, команда возобновления
burnex logs [run] [job/step] — показать логи прогона или шага
    --follow — продолжать показывать вывод по мере записи
burnex config — показать действующую конфигурацию и происхождение каждого значения
    --model — переопределить модель по умолчанию
    --agent — переопределить бэкенд по умолчанию
    --pipeline — раскрыть пайплайн (путь или burnex:<имя>) и показать агента, модель и effort каждого шага с источником
burnex schema — записать в .burnex/schema/ JSON Schema документов проекта, знающую предикаты загруженных плагинов
    --out — каталог вывода вместо .burnex/schema/
burnex plugins — печатать осмотр дерева плагинов: место, id, слой, модуль, состояние, сервисы и вклады
    --dump — то же самое — флаг ради совместимости, поведение команды от него не зависит
    --json — печатать ту же модель осмотра машинным JSON, без единой строки сверх
burnex package <action> [name] — пакеты пользователя: list — перечень со статусом, new <имя> — заготовка пакета, см. docs/packages.md
    --json — list: печатать перечень машинным JSON
    --home — new: завести пакет в слое home, а не проекта
burnex gc — уборка: две отдельные цели — файлы прогонов (умолчание) и записи хранилища расхода (--stats); без ключей только отчёт
    --older-than — удалить прогоны (или, вместе с --stats, записи) старше этой длительности, например 30d
    --stats — снять записи хранилища расхода вместо файлов прогонов; --failed и --project действуют только с ним
    --failed — отбирать отказавшие прогоны — только вместе с --stats
    --project — ограничить отбор ключом проекта — только вместе с --stats
burnex init — создать burnex.yml с примером работы или пайплайн по шаблону
    --force — перезаписать файлы заготовки или шаблона, если они уже есть
    --template — развернуть шаблон вместо минимального: fix-until-green, implement-review-verify, web-product
    --list-templates — перечислить шаблоны с описаниями и ничего не создавать
    --knowledge — развернуть практику памяти вместо пайплайна: fs — встроенный источник
burnex context [pipeline] — показать состав и размер контекста шага без запуска пайплайна
    --job — работа, для которой считается контекст
    --step — шаг, для которого считается контекст
    --input — значение входа пайплайна: --input имя=значение
burnex up — поднять витрину: наблюдение за всеми прогонами в браузере
    --foreground — держать сервер в текущем терминале, не отсоединяя его
    --install — поставить демон на автозапуск через launchd (только macOS)
burnex down — остановить витрину
    --uninstall — заодно убрать автозапуск через launchd (только macOS)
burnex update — обновить движок тем способом, каким он поставлен (managed, checkout, npm)
    --ref — ссылка вместо последнего тега; для npm — версия или dist-tag
    --no-restart — не перезапускать демон витрины после обновления
burnex skill <action> — install: установить skill Burnex в текущий проект
    --agent — для какого агента установить: codex, cursor или claude (обязательно)
burnex usage [run] — показать расход прогона по работам, шагам и попыткам
burnex backlog <action> [slug] — вести очередь улучшений backlog.md: list|pick|finish|settle|add|show, см. docs/backlog.md
    --file — путь к файлу очереди, по умолчанию backlog.md в рабочем каталоге
    --slots — pick: сколько пунктов взять за раз, по умолчанию 1
    --lanes — pick: раздать по дорожкам, имена через запятую — a,b
    --only — pick: взять именно этот пункт по слагу, а не первый свободный по очерёдности
    --stale-hours — pick: порог давности зависшего in_progress в часах, по умолчанию 6; для пунктов без владельца или с владельцем, о котором не судить
    --run-dir — pick --lanes: каталог для файлов item-<дорожка>.json на каждую заполненную дорожку; settle: тот же каталог, обязателен; show: записать пункт в item-a.json этого каталога
    --owner — pick: записать владельца пункта run:<id прогона>; finish: проставить исход, только если пункт не забран другим прогоном
    --status — finish: исход done либо failed; add: статус нового пункта, todo (по умолчанию) либо postponed
    --title — add: заголовок пункта, обязателен
    --why — add: зачем пункт нужен, обязателен
    --done-when — add: по чему пункт признаётся выполненным, обязателен
    --group — add: слаг группы смежности
    --track — add: метка веса, например express
    --needs — add: слаги зависимостей через запятую
    --goal — add: путь файла цели от каталога очереди
    --details — add: пути файлов подробностей через запятую
    --after — add: поставить пункт сразу за этим пунктом, по умолчанию в конец
    --reason — finish --status failed: причина отказа
burnex knowledge <action> — читать и проверять память репозитория: index|select|check|write, см. docs/knowledge.md
    --scope — select: области через запятую — src/**,test/**
    --id — select: идентификаторы через запятую
    --file — write: файл с описанием единицы знания
    --stdin — write: читать описание со стандартного ввода
    --json — вывести ответ источника как есть, машинным JSON
    --publish — check: опубликовать данными работы ключом true/false — есть ли среди нарушений index-overflow; только внутри шага прогона
    --record — check: датировать обнаруженные расхождения по якорям — без этого ключа check дерева не правит
burnex data <action> [key] [value] — опубликовать данные работы, видимые в витрине и подстановкой \${jobs.<работа>.data.<ключ>}: set|merge|get
    --run — поля прогона description и result вместо данных работы
    --json — merge: объект вида {"ключ": "значение"}, дописываемый поверх опубликованного
burnex render <what> <file> — отрисовать проектный документ burnex:design-doc в офлайн-HTML или OpenSpec design.md: design
    --format — формат: html | openspec, обязателен
    --out — путь файла результата; без него — в stdout
burnex merge-lanes [run] — свести названные дорожки прогона в дерево запуска: наложить, проверить, закоммитить зелёную
    --lanes — перечень дорожек через запятую, обязателен
    --check — команда проверки объединённого дерева, обязателен
    --file — путь к файлу очереди, по умолчанию backlog.md в рабочем каталоге
    --onto — свести на текущую вершину этой ветки под merge lock’ом, а не на стартовый коммит прогона
    --keep-claim — с --onto: несведённый пункт остаётся in_progress за прогоном, а не получает failed
burnex assert-clean — проверить чистоту каталога запуска и объявленных вложенных репозиториев (project.nested_repos), ничего не правя
    --allow — пути, правки которых чистоту не нарушают, через запятую
burnex project <action> — repos: дополнить документ дорожек (backlog pick --lanes) объявлениями репозиториев конфигурации
    --file — repos: файл с документом дорожек вместо стандартного ввода
burnex migrate-stepcast [path] — найти в проекте отсылки на прежнее имя движка stepcast и сказать, что исправить
    --files — сводка по файлам: сколько отсылок в каждом, без строк
    --json — печатать находки машинным JSON
burnex runs — перечислить прогоны проекта, новейшие первыми: состояние, начало, длительность, цена
    --limit — сколько прогонов показать, по умолчанию 20
    --json — печатать перечень машинным JSON
burnex doctor — проверить окружение: версия Node, git, конфигурация, агентские CLI в PATH, демон витрины, каталог прогонов — без запуска агентов
    --json — печатать отчёт машинным JSON
burnex completion <shell> — напечатать сценарий автодополнения оболочки (bash или zsh) по действующей таблице команд
burnex schedule [action] [entry] — расписания пайплайнов: ближайшие и последние срабатывания; pause/resume <запись> — пауза записи, enable/disable — сервис триггеров демона
burnex cancel [run] — остановить идущий прогон: его процесс получает тот же сигнал, что от Ctrl-C, останавливает шаги и сервисы и записывает исход canceled
    --force — не ждать шагов: второй сигнал, как повторный Ctrl-C, — прогон записывается оборванным
    --timeout — сколько секунд ждать записанного исхода, по умолчанию 60
    --json — печатать итог машинным JSON`;

const RUN_HELP = `Использование: burnex run [pipeline] [флаги]

  выполнить пайплайн

Флаги:
  --input <ключ=значение>      значение входа пайплайна: --input имя=значение; у входа type: text — --input имя=@файл
  --inputs                     показать входы пайплайна и пример команды, не запуская
  --env <ключ=значение>        переопределить объявленную переменную env пайплайна на этот прогон: --env ИМЯ=значение
  --dry-run                    только проверить, не запуская работы
  --shadow                     исполнить локальное, а действия шагов с external: true записать, не совершая (external обязателен у каждого шага)
  --agent <значение>           профиль или бэкенд агента на этот прогон — слой флага над defaults.agent; агент шага или работы документа, pipeline_agents и step_agents сильнее флага, агент корня документа — только при agent_policy: force
  --scheduled <значение>       пометить прогон как запущенный по расписанию в этот момент ISO 8601 с поясом (только с --schedule-entry)
  --schedule-entry <значение>  номер записи triggers.schedule, по которой запущен прогон (только с --scheduled)
  --catchup                    прогон — догон пропущенного момента (только с --scheduled)
  --quiet                      не печатать ход прогона

Примеры:
  burnex run
  burnex run burnex.yml --input topic=кеш
  burnex run burnex.yml --inputs
  burnex run --dry-run`;

describe('cli-help: обзор команд', () => {
  for (const argv of [[], ['help'], ['--help'], ['-h']] as const) {
    it(`burnex ${argv.join(' ') || '(без аргументов)'} печатает обзор в stdout с кодом 0`, async () => {
      const outcome = await cli(makeProject({}), argv);
      assert.equal(outcome.code, ExitCode.ok);
      assert.equal(outcome.stderr, '');
      assert.equal(outcome.stdout, OVERVIEW);
    });
  }

  it('обзор короток: строка на команду, без флагов', async () => {
    const outcome = await cli(makeProject({}), ['help']);
    const lines = outcome.stdout.split('\n');
    assert.ok(lines.length < 50, `обзор обязан помещаться на экран, строк: ${lines.length}`);
    assert.equal(lines.some((line) => /^\s+--[a-z]/.test(line)), false, 'флагов в обзоре быть не должно');
  });

  it('у каждой встроенной команды объявлен раздел: раздела «Прочие команды» в дефолтном составе нет', async () => {
    for (const row of COMMAND_ROWS) {
      assert.notEqual(row.command.spec.group, undefined, `команда ${row.command.name} обязана объявить group`);
    }
    const outcome = await cli(makeProject({}), ['help']);
    assert.doesNotMatch(outcome.stdout, /Прочие команды/);
  });

  it('каждая встроенная команда названа в обзоре', async () => {
    const outcome = await cli(makeProject({}), ['help']);
    for (const row of COMMAND_ROWS) {
      const name = row.command.name;
      assert.match(outcome.stdout, new RegExp(`(^  |, |^  .*, )${name}(  |,|$)`, 'm'), `команды ${name} нет в обзоре`);
    }
  });

  it('обзор в docs/run-layout.md совпадает с печатаемым дословно', async () => {
    const doc = readFileSync(fileURLToPath(new URL('../../docs/run-layout.md', import.meta.url)), 'utf8');
    assert.ok(doc.includes(`\`\`\`\n${OVERVIEW}\n\`\`\``), 'блок обзора в разделе «CLI» разошёлся с burnex help');
  });
});

describe('cli-help: полный перечень', () => {
  it('burnex help --all печатает все команды со всеми флагами порядком таблицы', async () => {
    const outcome = await cli(makeProject({}), ['help', '--all']);
    assert.equal(outcome.code, ExitCode.ok);
    assert.equal(outcome.stderr, '');
    assert.equal(outcome.stdout, HELP_ALL);
  });
});

describe('cli-help: справка одной команды', () => {
  for (const argv of [['help', 'run'], ['run', '--help'], ['run', '-h'], ['run', 'burnex.yml', '--dry-run', '--help']] as const) {
    it(`burnex ${argv.join(' ')} печатает справку команды в stdout с кодом 0`, async () => {
      const outcome = await cli(makeProject({}), argv);
      assert.equal(outcome.code, ExitCode.ok);
      assert.equal(outcome.stderr, '');
      assert.equal(outcome.stdout, RUN_HELP);
    });
  }

  it('обязательные позиционные аргументы — в угловых скобках, необязательные — в квадратных', async () => {
    const decide = await cli(makeProject({}), ['help', 'decide']);
    assert.match(decide.stdout, /^Использование: burnex decide <run> \[outcome\] \[флаги\]$/m);
    const logs = await cli(makeProject({}), ['help', 'logs']);
    assert.match(logs.stdout, /^Использование: burnex logs \[run\] \[job\/step\] \[флаги\]$/m);
    const pkg = await cli(makeProject({}), ['help', 'package']);
    assert.match(pkg.stdout, /^Использование: burnex package <action> \[name\] \[флаги\]$/m);
  });

  it('справка независимой команды не ждёт конфигурации и не исполняет команду', async () => {
    const project = makeProject({ '.burnex/config.yml': 'совсем_не_ключ: да\n' });
    for (const argv of [['init', '--help'], ['help', 'init']] as const) {
      const outcome = await cli(project, argv);
      assert.equal(outcome.code, ExitCode.ok);
      assert.match(outcome.stdout, /^Использование: burnex init \[флаги\]$/m);
      assert.match(outcome.stdout, /--force/);
    }
    assert.throws(() => readFileSync(project.path('burnex.yml')), 'init --help не должна ничего создавать');
  });

  it('справка неизвестной команды — отказ с подсказкой похожего имени', async () => {
    const outcome = await cli(makeProject({}), ['help', 'stauts']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.equal(
      outcome.stderr,
      'ошибка: Неизвестная команда: stauts\n  Возможно, вы имели в виду: status\n  Перечень команд: burnex help',
    );
  });
});

describe('cli-help: отказы разбора коротки и подсказывают', () => {
  it('неизвестная команда: ближайшие имена и указание на обзор, без перечня команд', async () => {
    const outcome = await cli(makeProject({}), ['lnit']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.equal(
      outcome.stderr,
      'ошибка: Неизвестная команда: lnit\n  Возможно, вы имели в виду: init, lint\n  Перечень команд: burnex help',
    );
  });

  it('неизвестная команда без похожих имён: только указание на обзор', async () => {
    const outcome = await cli(makeProject({}), ['frobnicate']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.equal(outcome.stderr, 'ошибка: Неизвестная команда: frobnicate\n  Перечень команд: burnex help');
  });

  it('неизвестный флаг: похожий флаг и указание на справку команды', async () => {
    const outcome = await cli(makeProject({}), ['run', '--dry', 'x']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.equal(
      outcome.stderr,
      'ошибка: Неизвестный флаг --dry у команды run\n  Возможно, вы имели в виду: --dry-run\n  Справка: burnex help run',
    );
  });

  it('неизвестный флаг без похожих: перечень флагов команды одной строкой', async () => {
    const outcome = await cli(makeProject({}), ['resume', '--bogus']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(
      outcome.stderr,
      'ошибка: Неизвестный флаг --bogus у команды resume\n  Флаги команды: --from, --set, --dry-run\n  Справка: burnex help resume',
    );
  });

  it('лишний позиционный аргумент: названо ожидаемое число аргументов и строка вызова', async () => {
    const outcome = await cli(makeProject({}), ['down', 'extra']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.equal(
      outcome.stderr,
      'ошибка: Команда down принимает не больше 0 позиционных аргументов, получено 1\n' +
        '  Использование: burnex down [флаги]\n' +
        '  Справка: burnex help down',
    );
  });

  it('отказ команды (файл пайплайна не найден): код возврата — ошибка конфигурации, названо место', async () => {
    const project = makeProject({});
    const outcome = await cli(project, ['run', 'nonexistent.yml']);
    assert.equal(outcome.code, ExitCode.configError);
    assert.equal(outcome.stdout, '');
    assert.match(outcome.stderr, /^ошибка: Файл не найден: /);
    assert.match(outcome.stderr, /nonexistent\.yml/);
  });

  for (const command of ['run', 'lint'] as const) {
    it(`burnex ${command} в каталоге без burnex.yml подсказывает burnex init`, async () => {
      const outcome = await cli(makeProject({}), [command]);
      assert.equal(outcome.code, ExitCode.configError);
      const text = `${outcome.stdout}\n${outcome.stderr}`;
      assert.match(text, /ошибка: В каталоге нет burnex\.yml/);
      assert.match(text, /burnex init/);
    });
  }
});

describe('cli-help: версия', () => {
  for (const argv of [['--version'], ['-V'], ['version']] as const) {
    it(`burnex ${argv[0]} печатает одну строку с версией пакета`, async () => {
      const outcome = await cli(makeProject({}), argv);
      const version = (JSON.parse(readFileSync(fileURLToPath(new URL('../../package.json', import.meta.url)), 'utf8')) as { version: string }).version;
      assert.equal(outcome.code, ExitCode.ok);
      assert.equal(outcome.stderr, '');
      assert.equal(outcome.stdout.split('\n').length, 1);
      assert.ok(outcome.stdout.startsWith(`burnex ${version}`), outcome.stdout);
    });
  }

  it('версия отвечает и при сломанной конфигурации', async () => {
    const project = makeProject({ '.burnex/config.yml': 'совсем_не_ключ: да\n' });
    const outcome = await cli(project, ['--version']);
    assert.equal(outcome.code, ExitCode.ok);
    assert.match(outcome.stdout, /^burnex /);
  });
});
