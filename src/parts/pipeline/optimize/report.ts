import type { Witness } from './history.js';
import type { Candidate, RuleResult } from './rules.js';
import type { Trace } from './trace.js';

/**
 * `report.md` разбора: то же, что в `candidates.json`, но для чтения
 * человеком (design.md изменения `agent-session-optimize`, Решение 8). Отчёт
 * ничего не применяет и ничего не обещает: величины в нём — наблюдаемые.
 */

export interface ReportInput {
  readonly runId: string;
  readonly jobId: string;
  readonly stepId: string;
  readonly trace?: Trace | undefined;
  readonly result?: RuleResult | undefined;
  readonly witnesses?: readonly Witness[];
  /** Замечания разбора: потолок времени, нечитаемый замок. */
  readonly notes?: readonly string[];
  /** Ошибки разбора: исход шага они не меняют, но обязаны быть видны. */
  readonly errors?: readonly string[];
}

const PROPOSAL_TEXT: Readonly<Record<Candidate['proposal'], string>> = {
  script: 'вынести в код — шаг `script`/`uses` до или после агента',
  context: 'получить до старта агента и положить в `context` шага',
  scope: 'сузить инструменты — `permissions.allow` и `mcp` шага',
  isolation: 'стабилизировать начало запроса — `user_mcp: false`, схема в тексте промпта',
};

/** Сколько пунктов списка показывать, прежде чем сослаться на `candidates.json`. */
const LIST_LIMIT = 10;
const REJECTED_LIMIT = 30;

function percent(share: number): string {
  return `${(share * 100).toFixed(1)}%`;
}

/** Номера вызовов диапазонами: `1–5, 8`. */
function ranges(calls: readonly number[]): string {
  const parts: string[] = [];
  let start: number | undefined;
  let previous: number | undefined;
  for (const call of [...calls, undefined]) {
    if (call !== undefined && previous !== undefined && call === previous + 1) {
      previous = call;
      continue;
    }
    if (start !== undefined && previous !== undefined) parts.push(start === previous ? `${start}` : `${start}–${previous}`);
    start = call;
    previous = call;
  }
  return parts.join(', ');
}

function listed(items: readonly string[]): string[] {
  const lines = items.slice(0, LIST_LIMIT).map((item) => `  - \`${item.replaceAll('`', "'")}\``);
  if (items.length > LIST_LIMIT) lines.push(`  - … ещё ${items.length - LIST_LIMIT}, полный список в \`candidates.json\``);
  return lines;
}

function candidateBlock(candidate: Candidate, index: number): string[] {
  const runs = candidate.evidence.runs;
  const own = runs[0];
  return [
    `### ${index + 1}. \`${candidate.id}\` — ${candidate.summary}`,
    '',
    `- Предложение: **${candidate.proposal}** — ${PROPOSAL_TEXT[candidate.proposal]}`,
    `- Цель: \`${candidate.target}\``,
    `- Наблюдалось: обращений к модели — ${candidate.round_trips ?? 'неизвестно (поток не размечает ходы)'}, ` +
      `вызовов ${candidate.calls}, байт результатов в контексте — ${candidate.observed_result_bytes}`,
    `- Свидетельства: вызовы ${own === undefined || own.calls.length === 0 ? '—' : ranges(own.calls)} этого прогона` +
      (runs.length > 1 ? `; те же в прогонах ${runs.slice(1).map((run) => `\`${run.run}\``).join(', ')}` : ''),
    '- Детерминированность — гипотеза: проверьте по трейсу, что аргументы выводимы без модели',
    // Получить до старта можно только то, что читает: у вызова MCP этого по
    // потоку не видно, в отличие от команды оболочки с распознанным синтаксисом.
    ...(candidate.target === 'mcp' && candidate.proposal === 'context'
      ? ['- Предупреждение: проверьте, что вызов только читает — у MCP-инструмента это по потоку не видно']
      : []),
    ...(candidate.items === undefined || candidate.items.length === 0 ? [] : ['- Что повторяется:', ...listed(candidate.items)]),
    '',
  ];
}

export function renderReport(input: ReportInput): string {
  const lines: string[] = [
    `# Разбор сессии шага ${input.jobId}/${input.stepId}`,
    '',
    `Прогон \`${input.runId}\`. Кандидаты — гипотезы правил без модели: ничего не применено,`,
    'решение и проверка эквивалентности — за человеком.',
    '',
  ];

  const errors = input.errors ?? [];
  if (errors.length > 0) {
    lines.push('## Ошибки разбора', '', ...errors.map((error) => `- ${error}`), '');
  }

  const { trace, result } = input;
  if (trace !== undefined && trace.format === 'unsupported') {
    lines.push(
      '## Формат не поддержан',
      '',
      'Поток шага не похож ни на `stream-json` Claude, ни на `--json` Codex: трейс пуст, кандидатов нет.',
      '',
    );
  }

  if (result !== undefined && trace !== undefined && trace.format !== 'unsupported') {
    lines.push('## Кандидаты', '');
    if (result.candidates.length === 0) {
      lines.push('Правила не нашли ни одного кандидата.', '');
    } else {
      result.candidates.forEach((candidate, index) => lines.push(...candidateBlock(candidate, index)));
    }

    lines.push('## Отклонённые', '');
    if (result.rejected_candidates.length === 0) {
      lines.push('Отклонённых нет.', '');
    } else {
      for (const rejected of result.rejected_candidates.slice(0, REJECTED_LIMIT)) {
        lines.push(`- \`${rejected.class}\` — ${rejected.summary}. Причина: ${rejected.reason}`);
      }
      if (result.rejected_candidates.length > REJECTED_LIMIT) {
        lines.push(`- … ещё ${result.rejected_candidates.length - REJECTED_LIMIT}, полный список в \`candidates.json\``);
      }
      lines.push('');
    }

    if (result.possible_programs.length > 0) {
      const calls = result.possible_programs.reduce((sum, program) => sum + program.calls.length, 0);
      lines.push(
        '## Возможные программы Codex',
        '',
        `Групп: ${result.possible_programs.length}, команд в них: ${calls} — несколько \`command_execution\` между двумя сообщениями модели.`,
        'Без захвата трафика не отличить несколько ходов от одной программы code mode, поэтому в серии `chain` они не идут.',
        '',
      );
    }
  }

  if (trace !== undefined) {
    const { coverage } = trace;
    lines.push(
      '## Покрытие потока',
      '',
      `- Формат: \`${trace.format}\`${trace.cliVersion === null ? '' : `, версия CLI ${trace.cliVersion}`}; попыток: ${trace.attempts}`,
      `- Вызовов инструментов: ${trace.calls.length}, из них субагентами: ${trace.calls.filter((call) => call.parent !== null).length}`,
      `- Строк: распознано ${coverage.recognized}, известных служебных ${coverage.service}, нераспознанных ${coverage.unrecognized} (${percent(coverage.unrecognizedShare)})`,
      '',
    );
  }

  const witnesses = input.witnesses ?? [];
  lines.push('## Свидетели', '');
  if (witnesses.length === 0) {
    lines.push('Прошлых прогонов этого шага в свидетелях нет.', '');
  } else {
    for (const witness of witnesses) {
      lines.push(
        `- \`${witness.runId}\` — вызовов ${witness.trace.calls.length}` +
          (witness.sameDefinition ? '' : '; определение шага отличается — в `prefetch` и `tool_scope` не учтён'),
      );
    }
    lines.push('');
  }

  const notes = input.notes ?? [];
  if (notes.length > 0) lines.push('## Замечания', '', ...notes.map((note) => `- ${note}`), '');

  return `${lines.join('\n').trimEnd()}\n`;
}
