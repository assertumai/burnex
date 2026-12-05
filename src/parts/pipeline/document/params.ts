import { BurnexError } from '../../../kernel/errors.js';
import { formatColumns } from '../../../kernel/cli/output.js';
import { suggest } from '../../../kernel/cli/suggest.js';
import { checkParamValue, type ParamSpec, type ParamValue } from './paramValue.js';
import type { RawParam } from './schema.js';

export type { ParamValue } from './paramValue.js';

/** Тип объявленного входа: `text` — та же строка, только многострочная. */
export type ParamType = RawParam['type'];

/** Одна претензия к переданным значениям: какой вход и что с ним не так. */
export interface ParamProblem {
  readonly name: string;
  readonly kind: 'missing' | 'unknown' | 'invalid';
  readonly message: string;
  /** Короткая подсказка к этой претензии: «возможно, имелся в виду …». */
  readonly hint?: string;
}

/**
 * Отказ сведения параметров. Все претензии разом, а не по одной на попытку:
 * человек, забывший три входа, узнаёт о всех трёх с первого запуска. Объявления
 * едут вместе с отказом — `burnex run` печатает по ним таблицу входов и
 * готовую команду, витрина раскладывает претензии по полям формы.
 */
export class ParamsError extends BurnexError {
  readonly problems: readonly ParamProblem[];
  readonly declared: Readonly<Record<string, RawParam>>;
  readonly what: 'inputs' | 'with';
  /** Строки подсказки до таблицы входов: перечень претензий либо подсказка единственной. */
  readonly details: readonly string[];

  constructor(
    problems: readonly ParamProblem[],
    declared: Readonly<Record<string, RawParam>>,
    context: { readonly file: string; readonly what: 'inputs' | 'with'; readonly where: string },
  ) {
    const only = problems.length === 1 ? problems[0] : undefined;
    const missing = problems.filter((problem) => problem.kind === 'missing').map((problem) => problem.name);
    const message =
      only !== undefined
        ? only.message
        : missing.length === problems.length
          ? `Не переданы обязательные ${context.what === 'inputs' ? 'входы' : 'параметры'}: ${missing.join(', ')}`
          : `${context.what === 'inputs' ? 'Входы пайплайна' : 'Параметры работы'} не подходят (${problems.length})`;
    const details =
      only !== undefined
        ? only.hint === undefined ? [] : [only.hint]
        : missing.length === problems.length
          ? []
          : problems.map((problem) =>
              // Подсказка недостающего («передайте --input …») в перечне
              // лишняя: таблица входов ниже говорит то же самое один раз.
              problem.hint === undefined || problem.kind === 'missing'
                ? `- ${problem.message}`
                : `- ${problem.message} (${lowerFirst(problem.hint)})`,
            );
    const table =
      context.what === 'inputs'
        ? ['Входы пайплайна:', ...inputsTable(declared).map((line) => `  ${line}`)]
        : [Object.keys(declared).length === 0 ? 'Объявленных параметров нет' : `Объявлены: ${Object.keys(declared).sort().join(', ')}`];
    super(message, {
      file: context.file,
      at: only === undefined ? context.where : `${context.where}.${only.name}`,
      hint: [...details, ...table].join('\n'),
    });
    this.problems = problems;
    this.declared = declared;
    this.what = context.what;
    this.details = details;
  }
}

function lowerFirst(text: string): string {
  return text === '' ? text : `${text[0]?.toLowerCase() ?? ''}${text.slice(1)}`;
}

/**
 * Свести объявленные параметры и переданные значения.
 *
 * Одна функция обслуживает и `inputs` пайплайна, и `params` работы: правила у
 * них одинаковые, а расходящиеся реализации разъехались бы на первой же
 * доработке.
 */
export function resolveParams(
  declared: Readonly<Record<string, RawParam>>,
  provided: Readonly<Record<string, ParamValue>>,
  context: { readonly file: string; readonly what: 'inputs' | 'with'; readonly owner?: string },
): Record<string, ParamValue> {
  const where = context.owner === undefined ? context.what : `${context.owner}.${context.what}`;
  const noun = context.what === 'inputs' ? 'Вход' : 'Параметр';
  const problems: ParamProblem[] = [];
  const names = Object.keys(declared);

  for (const name of Object.keys(provided)) {
    if (!(name in declared)) {
      const close = suggest(name, names);
      problems.push({
        name,
        kind: 'unknown',
        message: `${noun} ${name} не объявлен`,
        ...(close.length === 0 ? {} : { hint: `Возможно, имелся в виду: ${close.join(', ')}` }),
      });
    }
  }

  const out: Record<string, ParamValue> = {};

  for (const [name, spec] of Object.entries(declared)) {
    const raw = provided[name];

    if (raw === undefined) {
      if (spec.default !== undefined) {
        const checked = checkParam(spec, spec.default);
        if ('problem' in checked) problems.push({ name, kind: 'invalid', message: `Умолчание ${name}: ${checked.problem}` });
        else out[name] = checked.value;
        continue;
      }
      if (spec.required === true) {
        problems.push({
          name,
          kind: 'missing',
          message: `Не передан обязательный ${noun.toLowerCase()} ${name}`,
          hint: context.what === 'inputs' ? `Передайте --input ${name}=<значение>` : `Добавьте ${name} в with`,
        });
        continue;
      }
      // Необязательная строка без умолчания и без значения — пустая строка:
      // подстановка `${inputs.<имя>}` даёт пусто, а условие `if:` — ложь.
      // Не переданный флаг — ложь. Целому значения не придумать: оно остаётся
      // неопределённым, и отказывает только подстановка, которая его читает, —
      // объявление, работавшее до появления этого правила, работает и дальше.
      if (spec.type === 'string' || spec.type === 'text') out[name] = '';
      else if (spec.type === 'bool') out[name] = false;
      continue;
    }

    const checked = checkParam(spec, raw);
    if ('problem' in checked) {
      problems.push({
        name,
        kind: 'invalid',
        message: `${noun} ${name}: ${checked.problem}`,
        ...(checked.hint === undefined ? {} : { hint: checked.hint }),
      });
    } else {
      out[name] = checked.value;
    }
  }

  if (problems.length > 0) throw new ParamsError(problems, declared, { file: context.file, what: context.what, where });
  return out;
}

/**
 * Привести одно значение к объявленному типу и проверить перечень и границы
 * (`paramValue.ts`) и сказать отказ по-русски. Без исключения: и сведение, и
 * проверка объявления собирают претензии, а не обрываются на первой.
 */
export function checkParam(
  spec: ParamSpec,
  value: ParamValue,
): { readonly value: ParamValue } | { readonly problem: string; readonly hint?: string } {
  const checked = checkParamValue(spec, value);
  if ('value' in checked) return checked;
  const issue = checked.issue;
  switch (issue.code) {
    case 'enum': {
      const close = suggest(String(value), issue.allowed);
      return {
        problem: `значение ${String(value)} не из перечня: ${issue.allowed.join(', ')}`,
        ...(close.length === 0 ? {} : { hint: `Возможно, имелось в виду: ${close.join(', ')}` }),
      };
    }
    case 'bool':
      return { problem: `ожидается true или false, получено ${String(value)}` };
    case 'int':
      return { problem: `ожидается целое число, получено ${String(value)}` };
    case 'min':
      return { problem: `не меньше ${issue.limit}, получено ${String(value)}` };
    case 'max':
      return { problem: `не больше ${issue.limit}, получено ${String(value)}` };
  }
}

/**
 * Согласованность объявления: перечень — только у строки, границы — только у
 * целого, умолчание — из перечня и в границах. Схема зовёт её уточнением
 * объявления, и отказ называет ключ, а не ждёт запуска без значения.
 */
export function paramDeclarationIssues(
  param: Pick<RawParam, 'type' | 'enum' | 'min' | 'max' | 'default' | 'required'>,
): { readonly key: string; readonly message: string }[] {
  const issues: { key: string; message: string }[] = [];
  if (param.enum !== undefined && param.type !== 'string') {
    issues.push({ key: 'enum', message: `enum допустим только у входа типа string, а не ${param.type}` });
  }
  for (const key of ['min', 'max'] as const) {
    if (param[key] !== undefined && param.type !== 'int') {
      issues.push({ key, message: `${key} допустим только у входа типа int, а не ${param.type}` });
    }
  }
  if (param.min !== undefined && param.max !== undefined && param.min > param.max) {
    issues.push({ key: 'min', message: `min ${param.min} больше max ${param.max}` });
  }
  if (param.default !== undefined && issues.length === 0) {
    const checked = checkParam(param, param.default);
    if ('problem' in checked) issues.push({ key: 'default', message: `умолчание не подходит объявлению: ${checked.problem}` });
  }
  return issues;
}

/** Что объявление говорит о значении одной строкой: «по умолчанию en», «обязательный». */
function presence(spec: RawParam): string {
  if (spec.default !== undefined) return `по умолчанию ${String(spec.default)}`;
  return spec.required === true ? 'обязательный' : 'необязательный';
}

/** Тип для таблицы: перечень и границы видны прямо в нём. */
function typeLabel(spec: RawParam): string {
  if (spec.enum !== undefined) return spec.enum.join(' | ');
  if (spec.type === 'int' && (spec.min !== undefined || spec.max !== undefined)) {
    return `int ${spec.min ?? ''}..${spec.max ?? ''}`;
  }
  return spec.type;
}

/**
 * Таблица входов для CLI: имя, тип, обязательность или умолчание, описание.
 * Обязательные — первыми: с них начинается любой запуск.
 */
export function inputsTable(declared: Readonly<Record<string, RawParam>>): string[] {
  const entries = orderedParams(declared);
  if (entries.length === 0) return ['(пайплайн не объявляет входов)'];
  return formatColumns(entries.map(([name, spec]) => [name, typeLabel(spec), presence(spec), spec.description ?? '']));
}

/** Обязательные без умолчания — первыми, прочие в порядке объявления. */
export function orderedParams(declared: Readonly<Record<string, RawParam>>): [string, RawParam][] {
  const entries = Object.entries(declared);
  const needed = (spec: RawParam): boolean => spec.required === true && spec.default === undefined;
  return [...entries.filter(([, spec]) => needed(spec)), ...entries.filter(([, spec]) => !needed(spec))];
}

/** Слово для оболочки: простое — как есть, прочее — в одинарных кавычках. */
export function shellWord(value: string): string {
  return /^[\w@%+=:,./-]+$/.test(value) ? value : `'${value.replaceAll("'", `'\\''`)}'`;
}

/** Значение-образец для примера команды: пример объявления, первое из перечня, `@файл` для текста. */
function sampleValue(name: string, spec: RawParam): string {
  if (spec.example !== undefined && !/[\n\r]/.test(spec.example)) return spec.example;
  if (spec.enum !== undefined) return spec.enum[0] ?? `<${name}>`;
  switch (spec.type) {
    case 'text':
      return `@${name}.md`;
    case 'int':
      return String(spec.min ?? 1);
    case 'bool':
      return 'true';
    case 'string':
      return `<${name}>`;
  }
}

/**
 * Готовая команда запуска: переданные значения как есть, недостающие
 * обязательные — образцом. Необязательные без значения не пишутся: команда
 * должна быть короткой и сразу рабочей после подстановки.
 */
export function exampleRunCommand(
  target: string | undefined,
  declared: Readonly<Record<string, RawParam>>,
  provided: Readonly<Record<string, string>> = {},
): string {
  const parts = ['burnex', 'run', ...(target === undefined ? [] : [shellWord(target)])];
  for (const [name, spec] of orderedParams(declared)) {
    const given = provided[name];
    if (given !== undefined) parts.push('--input', shellWord(`${name}=${given}`));
    else if (spec.required === true && spec.default === undefined) parts.push('--input', shellWord(`${name}=${sampleValue(name, spec)}`));
  }
  return parts.join(' ');
}
