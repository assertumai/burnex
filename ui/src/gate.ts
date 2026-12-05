import type {
  AwaitingDecision,
  DecisionChoice,
  DecisionEffect,
  DecisionRecord,
  DecisionRound,
  EvidenceItem,
  Overview,
  RestartTarget,
  RunOverview,
} from './api';
import { fmtDuration } from './format';

/**
 * Решения карточки ожидания без отрисовки (`user-decision-steps`): порядок
 * очереди, слова об эффекте исхода, допуск отправки и тело запроса. Карточка
 * одна на страницу прогона и на экран «Решения» — и правила у неё одни.
 */

/** Запись очереди решений: ожидание вместе с прогоном и проектом, где оно идёт. */
export interface GateRow {
  readonly projectKey: string;
  /** Каталог проекта, если указатель его знает: человеку показывают имя каталога, а не ключ. */
  readonly projectPath?: string;
  readonly run: RunOverview;
  readonly awaiting: AwaitingDecision;
}

/**
 * Ожидания всех прогонов, самое давнее первым: дольше всех стоящий прогон
 * стоит дороже всех. Ожидания одного мига остаются в порядке обзора.
 */
export function gateRows(overview: Overview | undefined): readonly GateRow[] {
  const out: GateRow[] = [];
  for (const project of overview?.projects ?? []) {
    for (const run of project.runs) {
      for (const awaiting of run.awaiting ?? []) {
        out.push({
          projectKey: project.key,
          ...(project.path === undefined ? {} : { projectPath: project.path }),
          run,
          awaiting,
        });
      }
    }
  }
  return out
    .map((row, index) => ({ row, index }))
    .sort((a, b) => a.row.awaiting.since.localeCompare(b.row.awaiting.since) || a.index - b.index)
    .map(({ row }) => row);
}

/**
 * Точки перезапуска — ровно те, что предложил демон, с его подписями: только
 * он знает, с какого шага движок согласится начать заново. Подпись без текста
 * заменяется адресом шага в виде «работа › шаг».
 */
export function restartTargets(awaiting: AwaitingDecision): readonly RestartTarget[] {
  return (awaiting.restart_targets ?? []).map((target) => ({
    ...target,
    label: target.label.trim() === '' ? stepPath(target.from) : target.label,
  }));
}

/** Адрес шага `работа/шаг` словами для человека: «build › render». */
export function stepPath(address: string): string {
  return address.split('/').join(' › ');
}

/**
 * Принятое решение строкой для человека: подпись исхода вместо имени и
 * эффекта («You chose Stop»), точка перезапуска — «build › render». Имена
 * движка (исход, эффект, адрес) — в `details`, для подсказки.
 */
export function decidedText(
  decision: DecisionRecord,
  fields: unknown,
): { readonly text: string; readonly details: string } {
  const label = declaredOutcomeLabel(fields, decision.outcome) ?? humanOutcome(decision.outcome);
  const head = decision.by === 'deadline' ? `${label} was applied when the deadline passed` : `You chose ${label}`;
  const choice = decision.choice === undefined ? '' : ` · ${declaredChoiceLabel(fields, decision.choice) ?? decision.choice}`;
  const restart = decision.restart_from === undefined ? '' : ` · restarted from ${stepPath(decision.restart_from)}`;
  const details = [
    `outcome: ${decision.outcome}`,
    `effect: ${decision.effect}`,
    ...(decision.choice === undefined ? [] : [`choice: ${decision.choice}`]),
    ...(decision.restart_from === undefined ? [] : [`restart from: ${decision.restart_from}`]),
  ].join(' · ');
  return { text: `${head}${choice}${restart}`, details };
}

/**
 * Подпись варианта из полей шага, если перечень записан в документе. У
 * ссылки на список выше по графу подписи в полях нет — показывается `id`.
 */
function declaredChoiceLabel(fields: unknown, id: string): string | undefined {
  if (typeof fields !== 'object' || fields === null) return undefined;
  const choices = (fields as { readonly choices?: unknown }).choices;
  if (!Array.isArray(choices)) return undefined;
  for (const item of choices as unknown[]) {
    if (typeof item !== 'object' || item === null) continue;
    const record = item as { readonly id?: unknown; readonly label?: unknown };
    if (String(record.id) === id && typeof record.label === 'string' && record.label.trim() !== '') return record.label;
  }
  return undefined;
}

/** Подпись исхода из полей шага `decision` (`outcomes.<имя>.label`), если автор её дал. */
function declaredOutcomeLabel(fields: unknown, outcome: string): string | undefined {
  if (typeof fields !== 'object' || fields === null) return undefined;
  const outcomes = (fields as { readonly outcomes?: unknown }).outcomes;
  if (typeof outcomes !== 'object' || outcomes === null) return undefined;
  const spec = (outcomes as Record<string, unknown>)[outcome];
  if (typeof spec !== 'object' || spec === null) return undefined;
  const label = (spec as { readonly label?: unknown }).label;
  return typeof label === 'string' && label.trim() !== '' ? label : undefined;
}

/** Имя исхода без подписи — с заглавной буквы и без подчёркиваний: `stop` → «Stop». */
function humanOutcome(name: string): string {
  const words = name.replace(/[_-]+/g, ' ').trim();
  return words === '' ? name : words.charAt(0).toUpperCase() + words.slice(1);
}

/**
 * Может ли форма отправить исход: `reject` без причины и `restart` без
 * выбранного шага не отправляются (design.md, решение 11) — одна и та же
 * проверка непустоты для обоих полей.
 */
export function canSubmit(value: string): boolean {
  return value.trim() !== '';
}

/** Что исход сделает с прогоном — словами на самой кнопке исхода. */
const EFFECTS: Readonly<Record<DecisionEffect, { readonly verb: string; readonly consequence: string }>> = {
  continue: { verb: 'Continue', consequence: 'the run goes on to the next step' },
  reject: { verb: 'Reject', consequence: 'the run is canceled; a reason is required' },
  restart: { verb: 'Restart', consequence: 'the run starts again from a step you pick' },
};

export function effectVerb(effect: DecisionEffect): string {
  return EFFECTS[effect].verb;
}

export function effectConsequence(effect: DecisionEffect): string {
  return EFFECTS[effect].consequence;
}

/** Сколько ожидание уже стоит: «waiting 6m». Часы витрины и прогона разные — отрицательного не бывает. */
export function waitingText(since: string, now: number): string {
  const start = Date.parse(since);
  return Number.isNaN(start) ? 'waiting' : `waiting ${fmtDuration(Math.max(0, now - start))}`;
}

export interface DeadlineView {
  readonly text: string;
  /** Срок близко или прошёл: карточка выделяет строку словом, а не только цветом. */
  readonly urgent: boolean;
}

/** Срок, после которого движок решит сам. Меньше этого до срока — «скоро». */
const DEADLINE_SOON_MS = 10 * 60 * 1000;

/** Срок ожидания и исход, который движок применит по его истечении. */
export function deadlineView(awaiting: AwaitingDecision, now: number): DeadlineView | undefined {
  if (awaiting.deadline === undefined) return undefined;
  const at = Date.parse(awaiting.deadline);
  if (Number.isNaN(at)) return undefined;
  const fallback = awaiting.default_choice === undefined ? '' : ` with “${choiceLabel(awaiting, awaiting.default_choice)}”`;
  const auto =
    awaiting.on_expire === undefined
      ? 'the engine decides'
      : `“${outcomeLabel(awaiting, awaiting.on_expire)}”${fallback} applies`;
  const left = at - now;
  if (left <= 0) return { text: `deadline passed — ${auto}`, urgent: true };
  return { text: `${auto} automatically in ${fmtDuration(left)}`, urgent: left <= DEADLINE_SOON_MS };
}

export function outcomeLabel(awaiting: AwaitingDecision, outcome: string): string {
  return awaiting.outcomes[outcome]?.label ?? outcome;
}

/** Варианты выбора ожидания (`decision.choices`) — пусто у ожидания без выбора. */
export function gateChoices(awaiting: AwaitingDecision): readonly DecisionChoice[] {
  return awaiting.choices ?? [];
}

/** Подпись варианта: заданная, иначе `id`. */
export function choiceLabel(awaiting: AwaitingDecision, id: string): string {
  return awaiting.choices?.find((choice) => choice.id === id)?.label ?? id;
}

/** Нужен ли выбранному исходу вариант: только `continue` и только у ожидания с вариантами. */
function needsChoice(awaiting: AwaitingDecision, effect: DecisionEffect | undefined): boolean {
  return effect === 'continue' && gateChoices(awaiting).length > 0;
}

/** Что набрано в карточке: выбранный исход, причина или комментарий, точка перезапуска, вариант. */
export interface GateDraft {
  readonly outcome?: string;
  readonly reason: string;
  readonly from: string;
  /** `id` выбранного варианта; нет — не выбран. */
  readonly choice?: string;
}

export const EMPTY_GATE_DRAFT: GateDraft = { reason: '', from: '' };

/** Почему решение сейчас нельзя отправить; `undefined` — можно. */
export function gateBlocker(awaiting: AwaitingDecision, draft: GateDraft): string | undefined {
  const spec = draft.outcome === undefined ? undefined : awaiting.outcomes[draft.outcome];
  if (spec === undefined) return 'Choose an outcome';
  if (needsChoice(awaiting, spec.effect) && !gateChoices(awaiting).some((choice) => choice.id === draft.choice)) {
    return 'Pick one of the options';
  }
  if (spec.effect === 'reject' && !canSubmit(draft.reason)) return 'A reason is required to reject';
  if (spec.effect === 'restart' && (awaiting.restart_targets ?? []).length === 0) return 'No step can be restarted from here';
  if (spec.effect === 'restart' && !canSubmit(draft.from)) return 'Choose the step to restart from';
  return undefined;
}

/**
 * Подпись поля комментария — по тому, что исход сделает: у отклонения
 * причина обязательна, у перезапуска это просьба о правке, у продолжения —
 * заметка. Текст уходит с любым исходом и доходит до работ ниже по графу.
 */
export function reasonLabel(effect: DecisionEffect | undefined): string {
  if (effect === 'reject') return 'Why reject? (required)';
  if (effect === 'restart') return 'What should change? (optional)';
  return 'Note (optional)';
}

export function reasonPlaceholder(effect: DecisionEffect | undefined): string {
  if (effect === 'reject') return 'What is wrong — the run stops with this reason';
  if (effect === 'restart') return 'Tell the next attempt what to do differently';
  return 'Passed on with the decision';
}

/** Адрес файла прогона как есть — для картинок, документов и HTML материалов. */
export function rawFileUrl(address: string, path: string): string {
  return `/api/run/raw?run=${encodeURIComponent(address)}&path=${encodeURIComponent(path)}`;
}

/** Материалы ожидания, разложенные по тому, как карточка их показывает. */
export interface EvidenceView {
  readonly images: readonly EvidenceItem[];
  /** HTML — живой предпросмотр во фрейме. */
  readonly pages: readonly EvidenceItem[];
  /** Разметка и текст — читаются на месте. */
  readonly documents: readonly EvidenceItem[];
  readonly diffs: readonly EvidenceItem[];
  readonly links: readonly EvidenceItem[];
  /** Пункты, которых нет: не найдено, велико, сверх предела. */
  readonly missing: readonly EvidenceItem[];
}

export function evidenceView(evidence: readonly EvidenceItem[] | undefined): EvidenceView {
  const view = { images: [], pages: [], documents: [], diffs: [], links: [], missing: [] } as {
    [K in keyof EvidenceView]: EvidenceItem[];
  };
  for (const item of evidence ?? []) {
    if (item.kind === 'link') {
      if (item.url !== undefined && item.url !== '') view.links.push(item);
      continue;
    }
    if (item.problem !== undefined || item.path === undefined) {
      view.missing.push(item);
      continue;
    }
    if (item.kind === 'diff') view.diffs.push(item);
    else if (item.media_type?.startsWith('image/') === true) view.images.push(item);
    else if (item.media_type === 'text/html') view.pages.push(item);
    else if (item.media_type !== undefined) view.documents.push(item);
    else view.missing.push(item);
  }
  return view;
}

/** Ссылка материала открывается, только если это http(s): `javascript:` и прочее — текстом. */
export function safeLinkUrl(url: string | undefined): string | undefined {
  if (url === undefined) return undefined;
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : undefined;
  } catch {
    return undefined;
  }
}

/** Подпись материала: заданная автором, иначе имя файла. */
export function evidenceCaption(item: EvidenceItem): string {
  return item.title ?? item.name ?? item.url ?? (item.kind === 'diff' ? 'Changes' : 'Evidence');
}

/** Почему материала нет — словами для человека. */
export function evidenceProblem(item: EvidenceItem): string {
  switch (item.problem) {
    case 'too_large':
      return 'too large to show';
    case 'over_limit':
      return item.skipped === undefined ? 'over the evidence limit' : `${item.skipped} more over the evidence limit`;
    case 'unavailable':
      return 'not available — the working tree is not a git checkout';
    default:
      return 'not found';
  }
}

/** Сводка изменений строкой: «6 files, +120 −14». */
export function diffSummary(item: EvidenceItem): string {
  const files = item.files ?? 0;
  return `${files} ${files === 1 ? 'file' : 'files'}, +${item.added ?? 0} −${item.removed ?? 0}`;
}

/** Прошлый круг одной строкой: исход и, если был, комментарий. */
export function roundText(awaiting: AwaitingDecision, round: DecisionRound): string {
  const who = round.by === 'deadline' ? ' (deadline)' : '';
  const choice = round.choice === undefined ? '' : ` · ${choiceLabel(awaiting, round.choice)}`;
  return `${outcomeLabel(awaiting, round.outcome)}${choice}${who}`;
}

/** Размеры предпросмотра HTML: телефон, планшет и экран — у экрана ширина и высота по месту в карточке (нули). */
export const VIEWPORTS = [
  { id: 'phone', label: 'Phone', width: 390, height: 844 },
  { id: 'tablet', label: 'Tablet', width: 820, height: 1180 },
  { id: 'desktop', label: 'Desktop', width: 0, height: 0 },
] as const;

export type ViewportId = (typeof VIEWPORTS)[number]['id'];

/**
 * Масштаб фрейма, вписанного в доступное место: не крупнее натуральной
 * величины, не шире места и не выше предела высоты.
 */
export function fitScale(width: number, height: number, available: number, maxHeight: number): number {
  if (width <= 0 || height <= 0 || available <= 0) return 1;
  return Math.min(1, available / width, maxHeight / height);
}

/** Подпись кнопки отправки называет исход и его эффект: «Approve — continue». */
export function submitLabel(awaiting: AwaitingDecision, draft: GateDraft): string {
  const spec = draft.outcome === undefined ? undefined : awaiting.outcomes[draft.outcome];
  if (spec === undefined || draft.outcome === undefined) return 'Submit decision';
  const choice =
    needsChoice(awaiting, spec.effect) && draft.choice !== undefined ? ` — ${choiceLabel(awaiting, draft.choice)}` : '';
  return `Submit: ${outcomeLabel(awaiting, draft.outcome)}${choice}`;
}

export interface DecisionPayload {
  readonly run: string;
  readonly outcome: string;
  readonly step: string;
  readonly reason?: string;
  readonly from?: string;
  readonly choice?: string;
}

/**
 * Тело `POST /api/run/decision`. Пустой комментарий не уходит вовсе; точка
 * перезапуска — только у исхода `restart`, вариант — только у `continue`:
 * чужому исходу они не нужны.
 */
export function decisionPayload(address: string, awaiting: AwaitingDecision, draft: GateDraft): DecisionPayload | undefined {
  if (draft.outcome === undefined || gateBlocker(awaiting, draft) !== undefined) return undefined;
  const effect = awaiting.outcomes[draft.outcome]?.effect;
  const reason = draft.reason.trim();
  return {
    run: address,
    outcome: draft.outcome,
    step: `${awaiting.job}/${awaiting.step}`,
    ...(reason === '' ? {} : { reason }),
    ...(effect === 'restart' ? { from: draft.from } : {}),
    ...(needsChoice(awaiting, effect) && draft.choice !== undefined ? { choice: draft.choice } : {}),
  };
}
