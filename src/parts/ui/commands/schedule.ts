import { homedir } from 'node:os';

import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import { suggest } from '../../../kernel/cli/suggest.js';
import type { Config } from '../../pipeline/config/resolve.js';
import type { PipelineCommandEnv } from '../../pipeline/contract.js';
import { findProjectRoot, projectKey, shortRunId } from '../../pipeline/run/journal/paths.js';
import { daemonPaths, isAlive, readRecord } from '../daemon/daemon.js';
import { buildSchedule, type ProjectScheduleView, type ScheduleEntryView, type ScheduleOverview } from '../schedule.js';
import { readTriggerState, setEntryPaused, setServiceEnabled, triggerStatePath, type TriggerDecision } from '../triggers/state.js';

/**
 * `burnex schedule` — расписания пайплайнов и сервис триггеров с терминала.
 *
 * Читает то же, что экран «Schedule»: раскрытые документы пайплайнов
 * проектов и состояние сервиса в `~/.burnex/triggers.json`. Поэтому перечень
 * работает и без демона — и именно тогда прямо говорит, что без демона ничего
 * не срабатывает. Срабатывает сервис только в демоне (`burnex up`); команда
 * его не заменяет и прогонов не запускает.
 */

const ACTIONS = ['list', 'pause', 'resume', 'enable', 'disable'] as const;
type Action = (typeof ACTIONS)[number];

/** Местное время машины без секунд — так человек сверяет его с часами. */
function localTime(iso: string): string {
  const date = new Date(iso);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** «через 3 ч 20 мин» — грубо, до минут: точный момент стоит рядом. */
function untilText(iso: string, now: Date): string {
  const minutes = Math.max(0, Math.round((Date.parse(iso) - now.getTime()) / 60_000));
  if (minutes < 1) return 'меньше чем через минуту';
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const rest = minutes % 60;
  const parts = [days > 0 ? `${days} д` : '', hours > 0 ? `${hours} ч` : '', days === 0 && rest > 0 ? `${rest} мин` : ''].filter(
    (part) => part !== '',
  );
  return `через ${parts.join(' ')}`;
}

/** Адрес записи для `pause`/`resume`: пайплайн и номер записи. */
function entryId(pipeline: string, entry: ScheduleEntryView): string {
  return `${pipeline}#${entry.index}`;
}

function decisionText(decision: TriggerDecision): string {
  const when = localTime(decision.at);
  switch (decision.outcome) {
    case 'fired':
      return `${when} запущен${decision.catchup === true ? ' догоном' : ''}${decision.runId === undefined ? '' : ` → ${shortRunId(decision.runId)}`}`;
    case 'failed':
      return `${when} запуск не удался`;
    case 'skipped':
      return `${when} пропущен: ${
        {
          overlap: 'идёт прошлый прогон',
          paused: 'пауза',
          reset_window: 'окно лимита не сброшено',
          missed: 'старше окна догона',
          launch_failed: 'запуск не удался',
        }[decision.reason ?? 'missed']
      }`;
  }
}

function lastText(entry: ScheduleEntryView): string {
  const decision = entry.lastDecision;
  const run = entry.lastRun;
  // Решение сервиса — первым: пропуск после запуска новее запуска. Прогон
  // без решения — запущенный до сервиса или руками с `--scheduled`.
  if (decision !== undefined) {
    const status = decision.outcome === 'fired' && run !== undefined && run.runId === decision.runId && run.status !== undefined ? ` (${run.status})` : '';
    return `${decisionText(decision)}${status}`;
  }
  if (run !== undefined) {
    return `${localTime(run.moment)} → ${shortRunId(run.runId)}${run.status === undefined ? '' : ` (${run.status})`}${run.catchup ? ', догон' : ''}`;
  }
  return '—';
}

function stateText(entry: ScheduleEntryView): string {
  if (entry.error !== undefined) return 'ошибка';
  return entry.paused ? 'пауза' : 'активна';
}

function renderProject(project: ProjectScheduleView, now: Date): string[] {
  const lines = ['', project.projectPath];
  if (project.error !== undefined) {
    lines.push(`  конфигурация проекта не читается: ${project.error}`);
    return lines;
  }
  const rows: string[][] = [['  ЗАПИСЬ', 'ВЫРАЖЕНИЕ', 'ПОЯС', 'СЛЕДУЮЩИЙ', 'ПОСЛЕДНИЙ', 'СОСТОЯНИЕ']];
  for (const pipeline of project.pipelines) {
    for (const entry of pipeline.entries) {
      rows.push([
        `  ${entryId(pipeline.pipeline, entry)}`,
        entry.cron ?? '—',
        `${entry.timezone ?? '—'}${entry.defaultTimezone ? ' (машины)' : ''}`,
        entry.next === undefined ? '—' : `${localTime(entry.next)} (${untilText(entry.next, now)})`,
        lastText(entry),
        stateText(entry),
      ]);
    }
  }
  lines.push(...formatColumns(rows));
  for (const pipeline of project.pipelines) {
    for (const entry of pipeline.entries) {
      if (entry.error !== undefined) lines.push(`  ${entryId(pipeline.pipeline, entry)}: ${entry.error}`);
    }
  }
  for (const failure of project.pipelineErrors) lines.push(`  ${failure.pipeline} не раскрылся: ${failure.error}`);
  return lines;
}

function renderOverview(overview: ScheduleOverview, now: Date): string[] {
  const lines: string[] = [];
  const service = overview.service;
  if (service.present) {
    if (!service.running) {
      lines.push('демон: не запущен — расписания не срабатывают, пока не поднята витрина (burnex up)');
    } else {
      lines.push(`демон: работает${service.since === undefined ? '' : ` с ${localTime(service.since)}`} — расписания срабатывают, пока он поднят`);
    }
    if (service.corrupt !== undefined) {
      lines.push(
        `файл состояния расписаний был повреждён и отложен: ${service.corrupt.file} — сервис выключен; включить заново: burnex schedule enable`,
      );
    }
    lines.push(
      service.enabled
        ? `сервис триггеров: включён (догон в окне ${service.maxCatchupHours} ч${service.keepAwake ? ', keep_awake' : ''}) — выключить: burnex schedule disable`
        : 'сервис триггеров: выключен — моменты не запускаются; включить: burnex schedule enable',
    );
  }

  const withSchedules = overview.projects.filter((project) => project.pipelines.length > 0 || project.error !== undefined || project.pipelineErrors.length > 0);
  if (withSchedules.every((project) => project.pipelines.length === 0)) {
    lines.push('', 'Ни один пайплайн известных проектов не объявляет triggers.schedule.');
    lines.push('Объявить расписание: docs/pipeline-format.md, раздел «Расписание: triggers.schedule».');
  }
  for (const project of withSchedules) lines.push(...renderProject(project, now));
  if (withSchedules.some((project) => project.pipelines.length > 0)) {
    lines.push('', 'пауза записи: burnex schedule pause <запись>   снять: burnex schedule resume <запись>');
  }
  return lines;
}

interface ScheduleCommandOptions {
  readonly home?: string;
  readonly now?: Date;
}

function daemonRuntime(home: string): { running: boolean; since?: string } {
  const record = readRecord(daemonPaths(home));
  if (record !== undefined && isAlive(record.pid)) {
    return { running: true, ...(record.started_at === '' ? {} : { since: record.started_at }) };
  }
  // Демон прежней версии под `up --foreground` (агент launchd) записи
  // `ui.pid` не писал: о нём говорит отметка сервиса в файле состояния расписаний.
  const host = readTriggerState(triggerStatePath(home)).host;
  if (host !== undefined && isAlive(host.pid)) return { running: true, since: host.startedAt };
  return { running: false };
}

/**
 * Найти запись по адресу `<пайплайн>#<номер>` среди проектов. Пайплайн можно
 * назвать адресом, именем файла или именем без расширения; номер можно
 * опустить, когда запись у пайплайна одна. Предпочтение — проекту каталога
 * вызова: одноимённый пайплайн другого проекта его не перебивает.
 */
function findEntry(overview: ScheduleOverview, query: string, cwdKey: string): { key: string; id: string; project: string } {
  const hash = query.lastIndexOf('#');
  const name = hash === -1 ? query : query.slice(0, hash);
  const index = hash === -1 ? undefined : query.slice(hash + 1);
  const matchesName = (address: string): boolean => {
    const file = address.slice(address.lastIndexOf('/') + 1);
    return address === name || file === name || file.replace(/\.ya?ml$/, '') === name;
  };

  const candidates: { key: string; id: string; project: string; local: boolean }[] = [];
  const allIds: string[] = [];
  for (const project of overview.projects) {
    for (const pipeline of project.pipelines) {
      for (const entry of pipeline.entries) {
        allIds.push(entryId(pipeline.pipeline, entry));
        if (entry.key === undefined || !matchesName(pipeline.pipeline)) continue;
        if (index !== undefined && String(entry.index) !== index) continue;
        candidates.push({ key: entry.key, id: entryId(pipeline.pipeline, entry), project: project.projectPath, local: project.projectKey === cwdKey });
      }
    }
  }

  const local = candidates.filter((candidate) => candidate.local);
  const pool = local.length > 0 ? local : candidates;
  if (pool.length === 1) return pool[0]!;
  if (pool.length === 0) {
    const close = suggest(query, allIds);
    throw new BurnexError(`Записи расписания ${query} нет`, {
      hint: close.length > 0 ? `Возможно, имелось в виду: ${close.join(', ')}` : 'Перечень записей: burnex schedule',
    });
  }
  throw new BurnexError(`Под ${query} подходит несколько записей: ${pool.map((candidate) => candidate.id).join(', ')}`, {
    hint: 'Назовите запись с номером: <пайплайн>#<номер>; запустите команду из каталога нужного проекта',
  });
}

export async function runScheduleCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  config: Config,
  options: ScheduleCommandOptions = {},
): Promise<ExitCodeValue> {
  const home = options.home ?? homedir();
  const now = options.now ?? new Date();
  const action = (args.positional[0] ?? 'list') as Action;
  if (!ACTIONS.includes(action)) {
    const close = suggest(action, ACTIONS);
    throw new BurnexError(`Неизвестное действие schedule: ${action}`, {
      hint: `Действия: ${ACTIONS.join(', ')}${close.length > 0 ? `. Возможно, имелось в виду: ${close.join(', ')}` : ''}`,
    });
  }
  const stateFile = triggerStatePath(home);
  const project = findProjectRoot(cwd);

  if (action === 'enable' || action === 'disable') {
    setServiceEnabled(stateFile, action === 'enable', now);
    const runtime = daemonRuntime(home);
    write(action === 'enable' ? 'сервис триггеров включён' : 'сервис триггеров выключен — моменты не запускаются');
    if (action === 'enable') {
      write('пропущенные до этого мига моменты не догоняются');
      if (!runtime.running) write('демон не запущен: расписания начнут срабатывать после burnex up');
    }
    return ExitCode.ok;
  }

  const overview = await buildSchedule(config.runs.root, config, { home, now, runtime: daemonRuntime(home), alsoProject: project });

  if (action === 'list') {
    for (const line of renderOverview(overview, now)) write(line);
    return ExitCode.ok;
  }

  const query = args.positional[1];
  if (query === undefined) {
    throw new BurnexError(`burnex schedule ${action} ждёт запись: <пайплайн>#<номер>`, { hint: 'Перечень записей: burnex schedule' });
  }
  const found = findEntry(overview, query, projectKey(project));
  setEntryPaused(stateFile, found.key, action === 'pause');
  write(action === 'pause' ? `запись ${found.id} на паузе — её моменты пропускаются` : `запись ${found.id} снова активна`);
  return ExitCode.ok;
}

export const row = commandRow<PipelineCommandEnv>({
  name: 'schedule',
  spec: {
    description:
      'расписания пайплайнов: ближайшие и последние срабатывания; pause/resume <запись> — пауза записи, enable/disable — сервис триггеров демона',
    positional: ['action', 'entry'],
    requiredPositional: 0,
    group: 'observe',
    order: 8,
    summary: 'расписания: ближайшие и последние срабатывания, пауза',
    examples: ['burnex schedule', 'burnex schedule pause nightly#0', 'burnex schedule enable'],
  },
  run: (args, io, env) => runScheduleCommand(args, io.out, env.cwd, env.config),
});
