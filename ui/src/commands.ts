import { hrefForRoute, templateParamNames, type RouteDefinition, type RouteTable } from '../../src/parts/ui/routes.ts';
import { lastPathSegment, runState } from '../../src/parts/ui/runsView.ts';
import type { Overview, RunOverview, RunSnapshot } from './api';
import { waitingDecisions } from './attention';
import { resumeJob } from './runView';
import type { ThemePreference } from './theme';
import { statusLabel } from './ui/status';

/**
 * Команды палитры (`ui-dashboard`, «Палитра команд и сочетания клавиш»):
 * ждущие решения, действия (новый прогон, отмена и возобновление открытого
 * прогона), экраны действующего меню, недавние прогоны, а по запросу —
 * запуск пайплайна и смена темы. Модуль чистый — собирает и отбирает; окно
 * палитры рисует каркас, он же исполняет действия.
 *
 * Ни одного имени экрана здесь нет: экраны берутся из таблицы маршрутов, а
 * адрес прогона — из маршрута, чей путь несёт пару параметров `projectKey` и
 * `runId`, тем же правилом, каким каркас узнаёт прогон для потока событий.
 */

export type CommandGroup = 'Needs you' | 'Actions' | 'Go to' | 'Pipelines' | 'Recent runs';

/**
 * Действие команды, которое не переход: данные, а не замыкание, — модуль
 * остаётся чистым, исполняет действие каркас (`plugins/shell.tsx`).
 */
export type CommandAction =
  | { readonly kind: 'launch'; readonly projectKey?: string; readonly pipeline?: string }
  | { readonly kind: 'theme'; readonly theme: ThemePreference }
  | { readonly kind: 'cancel-run'; readonly address: string }
  | { readonly kind: 'resume-run'; readonly address: string; readonly projectKey: string; readonly from: string };

export interface Command {
  readonly id: string;
  readonly group: CommandGroup;
  readonly title: string;
  /** Пояснение справа от названия: проект, состояние, шаг. */
  readonly hint?: string;
  /** Куда ведёт команда; у команды-действия адреса нет. */
  readonly href?: string;
  readonly action?: CommandAction;
  /** Команда видна только по запросу: без набранного текста палитра её не показывает. */
  readonly searchOnly?: true;
  /** Состояние прогона для значка статуса; у экранов его нет. */
  readonly status?: string;
  /** Значок пункта меню строкой `nav.icon`. */
  readonly icon?: string;
  /** Сочетание перехода `g` + буква, если пункту оно назначено. */
  readonly shortcut?: string;
  /** Слова, по которым команда находится сверх названия и пояснения. */
  readonly keywords: string;
}

/** Маршрут страницы прогона — первый, чей путь требует и `projectKey`, и `runId`. */
export function runRoute(table: RouteTable): RouteDefinition | undefined {
  return table.find((route) => {
    const names = templateParamNames(route.path);
    return names.includes('projectKey') && names.includes('runId');
  });
}

/** Адрес страницы прогона по действующей таблице; `undefined` — маршрута прогона нет. */
export function runHref(table: RouteTable, projectKey: string, runId: string): string | undefined {
  const route = runRoute(table);
  return route === undefined ? undefined : hrefForRoute(route, { projectKey, runId });
}

export interface ScreenEntry {
  readonly id: string;
  readonly title: string;
  readonly href: string;
  readonly icon?: string;
  readonly group?: string;
  readonly shortcut?: string;
}

/** Пайплайн для палитры: что запускать и как его назвать. */
export interface PipelineEntry {
  readonly projectKey: string;
  readonly projectName: string;
  readonly file: string;
  readonly name: string;
}

/** Что ещё знает каркас сверх обзора: пайплайны, открытый прогон, тема. */
export interface CommandContext {
  readonly pipelines?: readonly PipelineEntry[];
  /** Снимок прогона, чья страница открыта, — для «Cancel run» и «Resume run». */
  readonly current?: RunSnapshot;
  readonly theme?: ThemePreference;
}

/** Сколько недавних прогонов палитра предлагает без запроса. */
export const RECENT_RUNS_LIMIT = 8;

const THEME_TITLE: Readonly<Record<ThemePreference, string>> = { system: 'System', light: 'Light', dark: 'Dark' };

/** Действия над открытым прогоном: отменить живой, возобновить упавший и ещё не продолженный. */
function runActions(current: RunSnapshot | undefined): Command[] {
  if (current === undefined) return [];
  const address = `${current.projectKey}/${current.runId}`;
  const name = current.pipeline === '' ? 'this run' : current.pipeline;
  if (current.alive === true && current.abandoned !== true) {
    return [
      {
        id: `cancel:${address}`,
        group: 'Actions',
        title: 'Cancel run',
        hint: name,
        action: { kind: 'cancel-run', address },
        icon: 'circle-x',
        keywords: 'cancel stop abort kill run',
      },
    ];
  }
  const from = resumeJob(current);
  if (current.failure === undefined || from === undefined || current.continuedIn !== undefined || current.filesGone || current.swept) {
    return [];
  }
  return [
    {
      id: `resume:${address}`,
      group: 'Actions',
      title: `Resume run from ${from}`,
      hint: name,
      action: { kind: 'resume-run', address, projectKey: current.projectKey, from },
      icon: 'rotate-ccw',
      keywords: 'resume retry continue restart run',
    },
  ];
}

/**
 * Слова состояния прогона для поиска: слово бейджа и слова тех быстрых видов
 * «Runs», в которые прогон попадает. Оборванный прогон бейдж называет
 * «Interrupted», а вид «Failed» показывает среди упавших — по «fail» палитра
 * обязана найти и его; ждущий решения находится по «waiting» и «needs you».
 */
function statusWords(run: RunOverview, state: string | undefined): string {
  const words: string[] = [];
  if (state !== undefined) words.push(state, statusLabel(state));
  if (run.status === 'failed' || run.status === 'budget_exceeded' || state === 'interrupted') words.push('failed');
  if (state === 'waiting') words.push('needs you input decision');
  else if (run.running && run.abandoned !== true && state !== 'interrupted') words.push('running');
  return words.join(' ');
}

export function buildCommands(
  screens: readonly ScreenEntry[],
  overview: Overview | undefined,
  table: RouteTable,
  context: CommandContext = {},
): readonly Command[] {
  const commands: Command[] = [];

  for (const wait of waitingDecisions(overview)) {
    const href = runHref(table, wait.projectKey, wait.runId);
    if (href === undefined) continue;
    commands.push({
      id: `decision:${wait.projectKey}/${wait.runId}/${wait.waitId}`,
      group: 'Needs you',
      title: wait.prompt === undefined || wait.prompt === '' ? `Decide: ${wait.step}` : wait.prompt,
      hint: `${wait.pipeline} · ${wait.projectName}`,
      href,
      status: 'waiting',
      keywords: `decision decide waiting needs you input ${wait.job} ${wait.step} ${wait.shortId}`,
    });
  }

  commands.push(...runActions(context.current));
  commands.push({
    id: 'action:new-run',
    group: 'Actions',
    title: 'New run',
    action: { kind: 'launch' },
    icon: 'play',
    keywords: 'new run launch start pipeline',
  });

  for (const screen of screens) {
    commands.push({
      id: `screen:${screen.id}`,
      group: 'Go to',
      title: screen.title,
      ...(screen.group === undefined ? {} : { hint: screen.group }),
      href: screen.href,
      ...(screen.icon === undefined ? {} : { icon: screen.icon }),
      ...(screen.shortcut === undefined ? {} : { shortcut: screen.shortcut }),
      keywords: 'go open screen',
    });
  }

  for (const pipeline of context.pipelines ?? []) {
    commands.push({
      id: `pipeline:${pipeline.projectKey}/${pipeline.file}`,
      group: 'Pipelines',
      title: `Run ${pipeline.name === '' ? pipeline.file : pipeline.name}`,
      hint: `${pipeline.projectName} · ${pipeline.file}`,
      action: { kind: 'launch', projectKey: pipeline.projectKey, pipeline: pipeline.file },
      icon: 'play',
      searchOnly: true,
      keywords: `pipeline run launch start ${pipeline.file}`,
    });
  }

  for (const theme of ['system', 'light', 'dark'] as const) {
    if (theme === context.theme) continue;
    commands.push({
      id: `theme:${theme}`,
      group: 'Actions',
      title: `Theme: ${THEME_TITLE[theme]}`,
      action: { kind: 'theme', theme },
      icon: theme === 'system' ? 'monitor' : theme === 'light' ? 'sun' : 'moon',
      searchOnly: true,
      keywords: 'theme appearance color scheme mode switch',
    });
  }

  const runs = (overview?.projects ?? []).flatMap((project) =>
    project.runs.map((run) => ({ project, run })),
  );
  runs.sort((a, b) => (b.run.startedAt ?? '').localeCompare(a.run.startedAt ?? ''));
  for (const { project, run } of runs) {
    const href = runHref(table, project.key, run.runId);
    if (href === undefined) continue;
    const state = runState(run);
    const projectName = project.path === undefined ? project.key : lastPathSegment(project.path);
    commands.push({
      id: `run:${project.key}/${run.runId}`,
      group: 'Recent runs',
      title: run.pipeline === '' ? run.shortId : run.pipeline,
      hint: `${projectName} · ${run.shortId}`,
      href,
      ...(state === undefined ? {} : { status: state }),
      keywords: `run ${run.runId} ${run.description ?? ''} ${statusWords(run, state)} ${run.pipelineFile ?? ''}`,
    });
  }

  return commands;
}

/**
 * Отбор по запросу: каждое слово обязано найтись в названии, пояснении или
 * словах команды. Совпавшие началом названия идут первыми; порядок групп и
 * порядок внутри группы сохраняется. Без запроса прогоны обрезаны до недавних.
 */
export function filterCommands(commands: readonly Command[], query: string): readonly Command[] {
  const words = query.toLowerCase().split(/\s+/).filter((word) => word !== '');
  if (words.length === 0) {
    let runs = 0;
    return commands.filter(
      (command) => command.searchOnly !== true && (command.group !== 'Recent runs' || ++runs <= RECENT_RUNS_LIMIT),
    );
  }
  const matched = commands.filter((command) => {
    const haystack = `${command.title} ${command.hint ?? ''} ${command.keywords}`.toLowerCase();
    return words.every((word) => haystack.includes(word));
  });
  const first = words[0] ?? '';
  const rank = (command: Command): number => (command.title.toLowerCase().startsWith(first) ? 0 : 1);
  // Устойчивая сортировка: внутри ранга порядок сборки сохраняется.
  return [...matched].sort((a, b) => rank(a) - rank(b));
}

/** Команды по группам в порядке первого появления группы — для отрисовки списка с заголовками. */
export function groupCommands(
  commands: readonly Command[],
): readonly { readonly group: CommandGroup; readonly items: readonly Command[] }[] {
  const groups = new Map<CommandGroup, Command[]>();
  for (const command of commands) {
    const items = groups.get(command.group) ?? [];
    items.push(command);
    groups.set(command.group, items);
  }
  return [...groups].map(([group, items]) => ({ group, items }));
}
