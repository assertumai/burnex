import { join } from 'node:path';

import { resolveConfig, type Config } from '../config/resolve.js';
import type { Registry } from '../../../kernel/registry.js';
import { BurnexError, ExitCode, isBurnexError, type ExitCodeValue } from '../../../kernel/errors.js';
import { findProjectRoot, shortRunId, type RunPaths } from '../run/journal/paths.js';
import type { AwaitingDecision, DecisionEffect, EvidenceItem, RestartTarget } from '../run/journal/schema.js';
import { formatBytes, formatDuration } from '../../../kernel/units.js';
import { isRunAlive, readManifest, readStatus, resolveRun } from '../run/journal/reader.js';
import { writeDecisionRecord } from '../run/journal/writer.js';
import { expandPipeline } from '../document/expand.js';
import type { PipelineCommandEnv } from '../contract.js';
import { pipelineStepAddresses, selectAwaiting, validateDecision } from '../run/decision.js';
import { unansweredWaits } from '../run/decisionCarry.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import { PIPELINE_SERVICES } from '../services.js';
import { formatDiagnostic } from './lint.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/**
 * `burnex decide` — единственный писатель решения (design.md изменения
 * `user-decision-steps`, решение 5): пишет `decisions/<wait_id>.json`
 * атомарной заменой, а ждущий процесс опрашивает этот каталог. Проверки —
 * общие с демоном и с движком (`parts/pipeline/run/decision.ts`), чтобы обе дороги к
 * решению соглашались, что оно допустимо.
 *
 * Конфигурация — из окружения команды, см. комментарий у `runRunCommand`.
 */
export async function runDecideCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  registry?: Registry,
  resolvedConfig?: Config,
): Promise<ExitCodeValue> {
  const config = resolvedConfig ?? resolveConfig({ cwd }).config;
  const projectRoot = findProjectRoot(cwd);

  try {
    const paths = resolveRun(config.runs.root, projectRoot, args.positional[0]);
    const status = readStatus(paths);
    const outcome = args.positional[1];
    const step = typeof args.flags.step === 'string' ? args.flags.step : undefined;

    // Прогон, оборванный посреди ожидания и уже сверенный читателем: вопрос
    // снят с состояния, а ответить на него некому. Говорится, что случилось и
    // как продолжить, а не голое «не ждёт решения».
    if ((status.awaiting ?? []).length === 0 && status.interrupted_at !== undefined) {
      const lost = unansweredWaits(paths);
      if (lost.length > 0) {
        const id = shortRunId(paths.runId);
        throw new BurnexError(
          `Прогон ${id} оборван, пока ждал решения на шаге ${lost.map((entry) => `${entry.job}/${entry.step}`).join(', ')}: решение уже некому применить`,
          {
            hint: `Продолжите: burnex resume ${id} — гейт откроется заново, с теми же материалами и историей решений`,
            exitCode: ExitCode.jobFailed,
          },
        );
      }
    }

    // Без исхода (или с --show) команда показывает, о чём спрашивают: вопрос,
    // исходы с их эффектом, срок и материалы — тем же перечнем, что видит
    // витрина, — и ничего не пишет.
    if (outcome === undefined || args.flags.show === true) {
      const pending = status.awaiting ?? [];
      const shown = step === undefined ? pending : [selectAwaiting(pending, step)];
      if (shown.length === 0) selectAwaiting(shown);
      for (const [index, entry] of shown.entries()) {
        if (index > 0) write('');
        for (const line of describeAwaiting(entry, paths, Date.now())) write(line);
      }
      return ExitCode.ok;
    }

    const reason = typeof args.flags.reason === 'string' ? args.flags.reason : undefined;
    const from = typeof args.flags.from === 'string' ? args.flags.from : undefined;
    const choice = typeof args.flags.choice === 'string' ? args.flags.choice : undefined;

    const awaiting = selectAwaiting(status.awaiting ?? [], step);

    const manifest = readManifest(paths);
    const expanded = expandPipeline({
      pipelinePath: manifest.pipeline_file,
      config,
      inputs: Object.fromEntries(Object.entries(manifest.inputs).map(([name, value]) => [name, String(value)])),
      ...(registry === undefined ? {} : { registry }),
      ...(manifest.pipeline_address === undefined ? {} : { projectRoot: manifest.project_root }),
    });
    const knownSteps = pipelineStepAddresses(expanded.pipeline);

    const validated = validateDecision(
      awaiting,
      {
        outcome,
        ...(reason === undefined ? {} : { reason }),
        ...(from === undefined ? {} : { restartFrom: from }),
        ...(choice === undefined ? {} : { choice }),
      },
      knownSteps,
    );

    writeDecisionRecord(paths, awaiting.wait_id, {
      outcome: validated.outcome,
      ...(validated.reason === undefined ? {} : { reason: validated.reason }),
      ...(validated.restartFrom === undefined ? {} : { restart_from: validated.restartFrom }),
      ...(validated.choice === undefined ? {} : { choice: validated.choice }),
    });

    write(
      `решение записано: ${awaiting.job}/${awaiting.step} → ${validated.outcome} (${validated.effect})${validated.choice === undefined ? '' : `, вариант ${validated.choice}`}`,
    );
    if (validated.restartRequested !== undefined) {
      write(
        `перезапуск с ${validated.restartFrom ?? ''}, а не с ${validated.restartRequested}${validated.restartNote === undefined ? '' : `: ${validated.restartNote}`}`,
      );
    }

    if (!isRunAlive(paths)) {
      write(
        `прогон ${shortRunId(paths.runId)} не идёт — решение применится при возобновлении: burnex resume ${shortRunId(paths.runId)} --from ${awaiting.job}/${awaiting.step}`,
      );
    }

    return ExitCode.ok;
  } catch (error) {
    if (!isBurnexError(error)) throw error;
    for (const line of formatDiagnostic({
      severity: 'error',
      message: error.message,
      ...(error.file === undefined ? {} : { file: error.file }),
      ...(error.at === undefined ? {} : { at: error.at }),
      ...(error.hint === undefined ? {} : { hint: error.hint }),
    })) {
      write(line);
    }
    return error.exitCode;
  }
}

/** Что эффект сделает с прогоном — словами, как на кнопке витрины. */
const EFFECT_TEXT: Readonly<Record<DecisionEffect, string>> = {
  continue: 'прогон идёт дальше',
  reject: 'прогон отменяется (нужна --reason)',
  restart: 'прогон начинается заново с выбранного шага (нужна --from)',
};

/** Что повторит точка перезапуска — словами для `decide --show`. */
const RESTART_SCOPE_TEXT: Readonly<Record<NonNullable<RestartTarget['why']> | RestartTarget['scope'], string>> = {
  step: 'этот шаг и всё после него',
  job: 'работа целиком',
  loop: 'цикл с первого прохода',
  shared_session: 'работа целиком — её шаги ведут общий диалог агента',
  attempts: 'работа целиком — шаги попытки не повторяются по отдельности',
};

const EVIDENCE_KIND: Readonly<Record<EvidenceItem['kind'], string>> = {
  image: 'картинка',
  file: 'файл',
  link: 'ссылка',
  diff: 'изменения',
};

const EVIDENCE_PROBLEM: Readonly<Record<NonNullable<EvidenceItem['problem']>, string>> = {
  not_found: 'не найден',
  too_large: 'слишком велик, не скопирован',
  over_limit: 'сверх предела материалов',
  unavailable: 'недоступно — дерево не под git',
};

/**
 * Ожидание для человека: вопрос, исходы с эффектом, срок, материалы путями
 * копий в каталоге прогона (их можно открыть прямо из терминала) и готовая
 * команда ответа.
 */
export function describeAwaiting(entry: AwaitingDecision, paths: RunPaths, now: number): string[] {
  const waited = Math.max(0, now - Date.parse(entry.since));
  const lines = [
    `ждёт решения: ${entry.job}/${entry.step}${Number.isNaN(waited) ? '' : ` (ждёт ${roughDuration(waited)})`}`,
    `  вопрос: ${entry.prompt ?? '—'}`,
  ];
  // Варианты — до исходов, как на карточке витрины: сначала «что», потом
  // «что с ним сделать».
  if ((entry.choices ?? []).length > 0) {
    lines.push('  варианты (--choice, обязателен для исхода с эффектом continue):');
    for (const choice of entry.choices ?? []) {
      const label = choice.label === undefined || choice.label === choice.id ? '' : ` «${choice.label}»`;
      lines.push(`    ${choice.id}${label}${choice.description === undefined ? '' : ` — ${oneLine(choice.description)}`}`);
    }
  }
  lines.push('  исходы:');
  for (const [name, spec] of Object.entries(entry.outcomes)) {
    const label = spec.label === undefined || spec.label === name ? '' : ` «${spec.label}»`;
    lines.push(`    ${name}${label} — ${EFFECT_TEXT[spec.effect]}`);
  }
  if (entry.deadline !== undefined) {
    const fallback = entry.default_choice === undefined ? '' : ` с вариантом ${entry.default_choice}`;
    lines.push(`  срок: ${entry.deadline}${entry.on_expire === undefined ? '' : `, по истечении — ${entry.on_expire}${fallback}`}`);
  }
  if ((entry.evidence ?? []).length > 0) {
    lines.push('  материалы:');
    for (const item of entry.evidence ?? []) lines.push(`    ${describeEvidence(item, paths)}`);
  }
  if ((entry.restart_targets ?? []).length > 0) {
    lines.push('  точки перезапуска (--from):');
    for (const target of entry.restart_targets ?? []) lines.push(`    ${target.from} — ${RESTART_SCOPE_TEXT[target.why ?? target.scope]}`);
  }
  for (const round of entry.history ?? []) {
    const choice = round.choice === undefined ? '' : ` (${round.choice})`;
    lines.push(`  прошлый круг: ${round.outcome}${choice}${round.reason === undefined ? '' : ` — ${round.reason}`}`);
  }
  const choiceFlag = (entry.choices ?? []).length > 0 ? ' --choice <id>' : '';
  lines.push(
    `  ответить: burnex decide ${shortRunId(paths.runId)} <исход>${choiceFlag} --step ${entry.job}/${entry.step} [--reason "…"]`,
  );
  return lines;
}

/** Пояснение варианта одной строкой: перевод строки в терминальном перечне ломал бы отступы. */
function oneLine(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

/** Длительность ожидания с точностью, нужной человеку: минуты, а с минуты меньше — секунды. */
function roughDuration(ms: number): string {
  const unit = ms >= 60_000 ? 60_000 : 1000;
  return formatDuration(Math.max(unit, Math.round(ms / unit) * unit));
}

function describeEvidence(item: EvidenceItem, paths: RunPaths): string {
  const kind = EVIDENCE_KIND[item.kind];
  const title = item.title === undefined ? '' : ` «${item.title}»`;
  if (item.kind === 'link') return `${kind}${title}: ${item.url ?? '—'}`;
  if (item.problem !== undefined) {
    const skipped = item.skipped === undefined ? '' : ` (ещё ${item.skipped})`;
    return `${kind}${title} ${item.name ?? ''} — ${EVIDENCE_PROBLEM[item.problem]}${skipped}`.replace(/ {2,}/g, ' ');
  }
  const summary =
    item.kind === 'diff' ? `: файлов ${item.files ?? 0}, +${item.added ?? 0} -${item.removed ?? 0}` : ` ${item.name ?? ''}`;
  const size = item.bytes === undefined || item.kind === 'diff' ? '' : ` (${formatBytes(item.bytes)})`;
  const where = item.path === undefined ? '' : ` → ${join(paths.dir, item.path)}`;
  return `${kind}${title}${summary}${size}${where}`;
}

/**
 * Встроенная команда, а не вклад плагина (design.md изменения
 * `user-decision-steps`, решение 10): команда читает состояние прогона и
 * пишет в его каталог, а читатель журнала и его раскладка плагинам не
 * опубликованы — публиковать их ради одной команды значило бы обещать
 * плагинам формат журнала.
 */
export const row = commandRow<PipelineCommandEnv>(
  {
    name: 'decide',
    spec: {
      description: 'принять решение по ожиданию прогона: burnex decide <run> <исход>; без исхода — показать, о чём спрашивают',
      positional: ['run', 'outcome'],
      requiredPositional: 1,
      flags: {
        show: { kind: 'boolean', description: 'показать ожидание — вопрос, исходы, срок и материалы, — ничего не решая' },
        step: { kind: 'string', description: 'адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях' },
        reason: { kind: 'string', description: 'комментарий к решению, доступный работам ниже как output.reason — обязателен для исхода с эффектом reject' },
        from: { kind: 'string', description: 'точка перезапуска job[/step] — обязательна для исхода с эффектом restart' },
        choice: { kind: 'string', description: 'id выбранного варианта — обязателен для исхода с эффектом continue, если шаг предлагает choices' },
      },
      group: 'continue',
      summary: 'принять решение по ожиданию прогона',
      order: 2,
      examples: ['burnex decide latest', 'burnex decide latest approve', 'burnex decide 3f9a1c reject --reason "нет тестов"'],
    },
    run: (args, io, env) => runDecideCommand(args, io.out, env.cwd, env.registry, env.config),
  },
  { inject: PIPELINE_SERVICES },
);
