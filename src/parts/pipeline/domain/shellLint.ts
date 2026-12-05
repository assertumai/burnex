import { basename } from 'node:path';

import type { ExpandedPipeline, Substitution, SubstitutionMap } from '../document/model.js';
import type { Diagnostic } from './lint.js';

/**
 * Линт подстановки недоверенных данных в текст, который исполнит оболочка.
 *
 * Выход шага и выход работы порождает модель (или команда, читающая чужие
 * данные), и значит, это данные, а не код. Попав в командную строку оболочки,
 * подстановка становится исполнением: значение `$(touch x)` выполнится. Таких
 * мест в документе три вида:
 *
 * - строковая форма `run` шага и сервиса — строку исполняет оболочка `shell`;
 * - форма списком, чей argv сам вызывает оболочку с флагом команды
 *   (`[sh, -c, '…']`) — тогда скрипт после `-c` та же командная строка;
 * - предикат `cmd` в `expect` и `until.check` — он всегда идёт через оболочку.
 *
 * Позиционные аргументы после скрипта (`[sh, -c, 'echo "$1"', _, "${…}"]`)
 * оболочка не разбирает как код — это и есть безопасная форма.
 */

/**
 * Значения, порождённые прогоном, а не автором: выходы шагов и выходы и данные
 * работ. Статус работы (`${jobs.<id>.status}`) — закрытый перечень движка
 * (`success`, `failed`, …), а не данные модели, и под правило не попадает.
 */
export function isUntrustedSubstitution(item: Substitution): boolean {
  if (item.namespace === 'steps') return true;
  return item.namespace === 'jobs' && item.path.split('.')[1] !== 'status';
}

const KNOWN_SHELLS = new Set(['sh', 'bash', 'zsh', 'dash', 'ksh', 'mksh', 'fish', 'ash']);

/** Флаги оболочки, за которыми следует собственный аргумент (`-o pipefail`). */
const FLAGS_WITH_ARGUMENT = new Set(['-o', '+o', '-O', '+O']);

/**
 * Индекс аргумента, который оболочка исполнит как скрипт, либо `undefined`,
 * если argv оболочку с флагом команды не вызывает.
 *
 * Оболочкой считается известная (`sh`, `bash`, … — в том числе по полному
 * пути и через `env`) и объявленная `shell` работы или шага: её собственные
 * флаги (`[bash, -lc]`) тоже признаются флагами команды. Скрипт — первый
 * операнд после флагов, если среди коротких флагов был `c`.
 */
export function shellScriptIndex(argv: readonly string[], configuredShell?: readonly string[]): number | undefined {
  let index = 0;
  if (argv[0] !== undefined && basename(argv[0]) === 'env') {
    index = 1;
    while (index < argv.length) {
      const arg = argv[index] as string;
      if (arg.startsWith('-') || /^[A-Za-z_][A-Za-z0-9_]*=/.test(arg)) index += 1;
      else break;
    }
  }
  const program = argv[index];
  if (program === undefined) return undefined;
  const configured = configuredShell?.[0];
  const isConfigured = configured !== undefined && (program === configured || basename(program) === basename(configured));
  if (!KNOWN_SHELLS.has(basename(program)) && !isConfigured) return undefined;
  const commandFlags = new Set(isConfigured ? (configuredShell ?? []).slice(1) : []);

  let command = false;
  for (let i = index + 1; i < argv.length; i += 1) {
    const arg = argv[i] as string;
    if (arg === '--' || arg === '-') return command ? (i + 1 < argv.length ? i + 1 : undefined) : undefined;
    if (commandFlags.has(arg)) {
      command = true;
      continue;
    }
    if (FLAGS_WITH_ARGUMENT.has(arg)) {
      i += 1;
      continue;
    }
    if (arg.startsWith('--')) {
      if (arg === '--command') command = true;
      continue;
    }
    if (/^[-+][A-Za-z]+$/.test(arg)) {
      if (arg.startsWith('-') && arg.includes('c')) command = true;
      continue;
    }
    return command ? i : undefined;
  }
  return undefined;
}

const SAFE_FORM =
  "передайте значение позиционным аргументом после скрипта — [sh, -c, 'echo \"$1\"', _, \"${…}\"] — либо через env шага или файл";

function kindOf(item: Substitution): string {
  return item.namespace === 'steps' ? 'шага' : 'работы';
}

export function checkShellInjection(expanded: ExpandedPipeline, push: (diagnostic: Diagnostic) => void): void {
  const { pipeline, substitutions } = expanded;
  for (const job of pipeline.jobs) {
    for (const step of job.steps) {
      const at = `jobs.${job.id}.steps.${step.index - 1}`;
      const where = `Шаг ${job.id}/${step.id}`;
      if (step.kind === 'run') {
        checkCommand(step.command, step.shell, `${at}.run`, where, job.source, substitutions, push);
      }
      if (step.kind === 'plugin') continue;
      step.expect.forEach((predicate, index) => {
        if (predicate.kind !== 'cmd') return;
        checkCmdPredicate(`${at}.expect.${index}.cmd`, where, job.source, substitutions, push);
      });
    }
    (job.until?.check ?? []).forEach((predicate, index) => {
      if (predicate.kind !== 'cmd') return;
      checkCmdPredicate(`jobs.${job.id}.until.check.${index}.cmd`, `Работа ${job.id}`, job.source, substitutions, push);
    });
    for (const service of job.services ?? []) {
      checkCommand(
        service.command,
        service.shell,
        `jobs.${job.id}.services.${service.name}.run`,
        `Сервис ${service.name} работы ${job.id}`,
        job.source,
        substitutions,
        push,
      );
    }
  }
}

function untrustedAt(substitutions: SubstitutionMap, key: string): Substitution | undefined {
  return (substitutions.get(key) ?? []).find(isUntrustedSubstitution);
}

function checkCommand(
  command: readonly string[] | string,
  shell: readonly string[] | undefined,
  at: string,
  where: string,
  file: string,
  substitutions: SubstitutionMap,
  push: (diagnostic: Diagnostic) => void,
): void {
  if (typeof command === 'string') {
    // Вывод модели — это данные. В строковой форме они попадают в командную
    // строку оболочки, и подстановка становится исполнением.
    const found = untrustedAt(substitutions, at);
    if (found === undefined) return;
    push({
      severity: 'error',
      message: `${where} подставляет вывод ${kindOf(found)} в строковую форму run`,
      file,
      at,
      hint: `Используйте форму списком argv: подстановка ${found.expression} в командную строку исполняема`,
    });
    return;
  }

  const script = shellScriptIndex(command, shell);
  if (script === undefined) return;
  const found = untrustedAt(substitutions, `${at}.${script}`);
  if (found === undefined) return;
  push({
    severity: 'error',
    message: `${where} подставляет вывод ${kindOf(found)} в скрипт оболочки ${command.slice(0, script).join(' ')}`,
    file,
    at: `${at}.${script}`,
    hint: `Подстановка ${found.expression} внутри скрипта оболочки исполняема так же, как в строковой форме run: ${SAFE_FORM}`,
  });
}

function checkCmdPredicate(
  at: string,
  where: string,
  file: string,
  substitutions: SubstitutionMap,
  push: (diagnostic: Diagnostic) => void,
): void {
  const found = untrustedAt(substitutions, at);
  if (found === undefined) return;
  push({
    severity: 'error',
    message: `${where} подставляет вывод ${kindOf(found)} в предикат cmd`,
    file,
    at,
    hint: `Предикат cmd исполняется оболочкой, и подстановка ${found.expression} в нём исполняема. Передайте значение через env ("$ИМЯ" в кавычках) либо проверьте его предикатом schema или matches`,
  });
}
