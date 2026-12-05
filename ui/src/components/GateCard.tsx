import { useEffect, useId, useRef, useState, type JSX, type KeyboardEvent, type ReactNode } from 'react';

import {
  Alert,
  AlertDescription,
  Button,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@burnex/ui';
import { decideRun, type AwaitingDecision } from '../api';
import {
  EMPTY_GATE_DRAFT,
  deadlineView,
  decisionPayload,
  effectConsequence,
  effectVerb,
  gateBlocker,
  gateChoices,
  outcomeLabel,
  reasonLabel,
  reasonPlaceholder,
  restartTargets,
  roundText,
  submitLabel,
  waitingText,
  type GateDraft,
} from '../gate';
import { useNow } from '../useNow';
import { GateEvidence } from './GateEvidence';
import { StatusGlyph } from './StatusGlyph';
import './gateCard.css';
import './primaryAction.css';

/**
 * Карточка ожидания решения (`user-decision-steps`): вопрос, объявленные
 * исходы с эффектом каждого, причина или комментарий, точка перезапуска и
 * отправка. Одна на страницу прогона и на экран «Решения»: решать можно там,
 * где видно, о чём вопрос, а диалог при этом один.
 *
 * Исход выбирается, а не применяется щелчком: у решения есть последствие
 * (прогон отменяется или начинается заново), и между выбором и отправкой
 * человек видит, что именно произойдёт. Кнопки строятся только по исходам,
 * объявленным самим ожиданием (design.md, решение 1).
 */

/** Сколько прошлых кругов видно без раскрытия: свежие важнее. */
const ROUNDS_SHOWN = 2;

/** Сколько карточка ждёт, что движок применит решение, прежде чем сказать, что он молчит. */
const APPLY_GRACE_MS = 15_000;

type Sent = { readonly outcome: string; readonly stalled: boolean };

export interface GateCardProps {
  /** Адрес прогона `<проект>/<прогон>`. */
  readonly address: string;
  readonly awaiting: AwaitingDecision;
  /** Где это ожидание: проект, пайплайн, прогон, шаг — строкой под вопросом. */
  readonly context: ReactNode;
  /** Процесс прогона мёртв: решение применится только возобновлением. */
  readonly abandoned?: { readonly shortId: string };
  /** «Сейчас» для проверок; без него карточка тикает сама. */
  readonly now?: number;
  /** Начальный черновик — статическому рендеру проверок. */
  readonly initialDraft?: GateDraft;
  readonly decide?: typeof decideRun;
}

export function GateCard({
  address,
  awaiting,
  context,
  abandoned,
  now: fixedNow,
  initialDraft = EMPTY_GATE_DRAFT,
  decide = decideRun,
}: GateCardProps): JSX.Element {
  const [draft, setDraft] = useState<GateDraft>(initialDraft);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [sent, setSent] = useState<Sent | undefined>(undefined);
  const ticking = useNow(1000, fixedNow === undefined);
  const now = fixedNow ?? ticking;
  const titleId = useId();
  const reasonId = useId();
  const options = useRef<(HTMLButtonElement | null)[]>([]);
  const choiceButtons = useRef<(HTMLButtonElement | null)[]>([]);

  const names = Object.keys(awaiting.outcomes);
  const choices = gateChoices(awaiting);
  const effect = draft.outcome === undefined ? undefined : awaiting.outcomes[draft.outcome]?.effect;
  const blocker = gateBlocker(awaiting, draft);
  const deadline = deadlineView(awaiting, now);
  // Точки перезапуска предлагает демон вместе с ожиданием: карточка их не
  // придумывает — шаг, с которого движок не начнёт, выбирать незачем.
  const targets = restartTargets(awaiting);
  const locked = busy || sent?.stalled === false;

  // Принятое демоном решение применяет порождённая команда: карточка исчезнет
  // вместе с ожиданием. Если не исчезла — молчать об этом нельзя.
  useEffect(() => {
    if (sent === undefined || sent.stalled) return undefined;
    const timer = setTimeout(() => setSent({ ...sent, stalled: true }), APPLY_GRACE_MS);
    return () => clearTimeout(timer);
  }, [sent]);

  const choose = (outcome: string): void => {
    setError(undefined);
    setDraft((current) => ({ ...current, outcome }));
  };

  const pick = (choice: string): void => {
    setError(undefined);
    setDraft((current) => ({ ...current, choice }));
  };

  /** Стрелки ходят по исходам, как по радиогруппе: выбор идёт за фокусом. */
  const onOptionKey = (event: KeyboardEvent<HTMLButtonElement>, index: number): void => {
    const next = radioStep(event, index, names.length);
    const name = next === undefined ? undefined : names[next];
    if (next === undefined || name === undefined) return;
    choose(name);
    options.current[next]?.focus();
  };

  /** Те же стрелки — по вариантам выбора. */
  const onChoiceKey = (event: KeyboardEvent<HTMLButtonElement>, index: number): void => {
    const next = radioStep(event, index, choices.length);
    const id = next === undefined ? undefined : choices[next]?.id;
    if (next === undefined || id === undefined) return;
    pick(id);
    choiceButtons.current[next]?.focus();
  };

  const submit = (): void => {
    const payload = decisionPayload(address, awaiting, draft);
    if (payload === undefined) return;
    setBusy(true);
    setError(undefined);
    decide(payload)
      .then(() => {
        setBusy(false);
        setSent({ outcome: outcomeLabel(awaiting, payload.outcome), stalled: false });
      })
      .catch((cause: unknown) => {
        setBusy(false);
        // Отказ маршрута показан на месте этой карточки, не гася остальные
        // (design.md, решение 11).
        setError(cause instanceof Error ? cause.message : String(cause));
      });
  };

  return (
    <section className="gate-card" role="group" aria-labelledby={titleId}>
      <div className="gate-head">
        <span className="status-word tone-attention">
          <StatusGlyph tone="attention" />
          Needs your decision
        </span>
        <span className="gate-meta small">
          {waitingText(awaiting.since, now)}
          {deadline === undefined ? null : (
            <>
              {' · '}
              <span className={deadline.urgent ? 'gate-deadline urgent' : 'gate-deadline'}>
                {deadline.urgent ? 'soon: ' : ''}
                {deadline.text}
              </span>
            </>
          )}
        </span>
      </div>

      <h3 id={titleId} className="gate-question">
        {awaiting.prompt ?? 'This step waits for a decision'}
      </h3>
      <div className="gate-context small">{context}</div>

      {abandoned === undefined ? null : (
        <Alert variant="warning" className="decision-abandoned">
          <AlertDescription>
            process is not responding — the decision applies on resume:{' '}
            <code>
              burnex resume {abandoned.shortId} --from {awaiting.job}/{awaiting.step}
            </code>
          </AlertDescription>
        </Alert>
      )}

      <History awaiting={awaiting} />

      <GateEvidence address={address} evidence={awaiting.evidence} />

      {/* Варианты — над исходами: сначала «что», потом «что с ним сделать». */}
      {choices.length === 0 ? null : (
        <div className="gate-choices" role="radiogroup" aria-label="Options">
          {choices.map((choice, index) => {
            const checked = draft.choice === choice.id;
            return (
              <button
                key={choice.id}
                ref={(element) => {
                  choiceButtons.current[index] = element;
                }}
                type="button"
                role="radio"
                aria-checked={checked}
                tabIndex={checked || (draft.choice === undefined && index === 0) ? 0 : -1}
                className={`gate-choice${checked ? ' checked' : ''}`}
                title={choice.label === undefined ? undefined : choice.id}
                disabled={locked}
                onClick={() => pick(choice.id)}
                onKeyDown={(event) => onChoiceKey(event, index)}
              >
                <span className="gate-outcome-mark" aria-hidden="true" />
                <span className="gate-outcome-body">
                  <span className="gate-choice-label">{choice.label ?? choice.id}</span>
                  {choice.description === undefined ? null : (
                    <span className="gate-choice-description">{choice.description}</span>
                  )}
                </span>
              </button>
            );
          })}
        </div>
      )}

      <div className="gate-outcomes" role="radiogroup" aria-label="Outcome">
        {names.map((name, index) => {
          const spec = awaiting.outcomes[name];
          if (spec === undefined) return null;
          const checked = draft.outcome === name;
          return (
            <button
              key={name}
              ref={(element) => {
                options.current[index] = element;
              }}
              type="button"
              role="radio"
              aria-checked={checked}
              // Одна остановка табуляции на группу: внутри ходят стрелками.
              tabIndex={checked || (draft.outcome === undefined && index === 0) ? 0 : -1}
              className={`gate-outcome effect-${spec.effect}${checked ? ' checked' : ''}`}
              disabled={locked}
              onClick={() => choose(name)}
              onKeyDown={(event) => onOptionKey(event, index)}
            >
              <span className="gate-outcome-mark" aria-hidden="true" />
              <span className="gate-outcome-body">
                <span className="gate-outcome-label">{spec.label ?? name}</span>
                <span className="gate-outcome-effect">
                  <b>{effectVerb(spec.effect)}</b> — {effectConsequence(spec.effect)}
                </span>
              </span>
            </button>
          );
        })}
      </div>

      {effect === undefined ? null : (
        <div className="gate-form">
          {effect !== 'restart' ? null : (
            <div className="gate-field">
              <span className="gate-field-label">Restart from</span>
              {targets.length === 0 ? (
                <span className="small dim">This run offers no step to restart from — choose another outcome.</span>
              ) : (
                <Select
                  value={draft.from}
                  disabled={locked}
                  onValueChange={(from) => {
                    setError(undefined);
                    setDraft((current) => ({ ...current, from }));
                  }}
                >
                  <SelectTrigger aria-label="Restart from step" className="decision-step-select">
                    <SelectValue placeholder="Choose a step" />
                  </SelectTrigger>
                  <SelectContent>
                    {targets.map((target) => (
                      <SelectItem key={target.from} value={target.from} title={target.from}>
                        {target.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </div>
          )}
          <div className="gate-field">
            <label className="gate-field-label" htmlFor={reasonId}>
              {reasonLabel(effect)}
            </label>
            <textarea
              id={reasonId}
              className="sc-input gate-reason"
              rows={2}
              required={effect === 'reject'}
              aria-required={effect === 'reject'}
              placeholder={reasonPlaceholder(effect)}
              value={draft.reason}
              disabled={locked}
              onChange={(event) => setDraft((current) => ({ ...current, reason: event.target.value }))}
            />
          </div>
        </div>
      )}

      <div className="gate-actions">
        <Button
          className={effect === 'reject' ? 'gate-submit primary-action destructive' : 'gate-submit primary-action'}
          disabled={locked || blocker !== undefined}
          aria-busy={busy}
          onClick={submit}
        >
          {busy ? 'Sending…' : submitLabel(awaiting, draft)}
        </Button>
        {/* Причина выключенной кнопки — словами рядом с ней. */}
        {blocker === undefined || locked ? null : <span className="small dim">{blocker}</span>}
        <span className="small gate-sent" role="status" aria-live="polite">
          {sent === undefined
            ? ''
            : sent.stalled
              ? `Decision “${sent.outcome}” was sent, but the run has not applied it yet. Check that the run process is alive, or send it again.`
              : `Decision “${sent.outcome}” sent — the run applies it in a moment.`}
        </span>
      </div>

      {error === undefined ? null : (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
    </section>
  );
}

/** Следующая позиция радиогруппы по стрелке, по кругу; не стрелка — `undefined`. */
function radioStep(event: KeyboardEvent<HTMLButtonElement>, index: number, count: number): number | undefined {
  const delta =
    event.key === 'ArrowDown' || event.key === 'ArrowRight'
      ? 1
      : event.key === 'ArrowUp' || event.key === 'ArrowLeft'
        ? -1
        : 0;
  if (delta === 0 || count === 0) return undefined;
  event.preventDefault();
  return (index + delta + count) % count;
}

/**
 * Что человек отвечал на прошлых кругах того же шага (шаг решения внутри
 * цикла): исход и комментарий. Тихой строкой под вопросом, свежие сверху
 * видны сразу, остальные — за раскрытием.
 */
function History({ awaiting }: { readonly awaiting: AwaitingDecision }): JSX.Element | null {
  const [all, setAll] = useState(false);
  const rounds = awaiting.history ?? [];
  if (rounds.length === 0) return null;
  const numbered = rounds.map((round, index) => ({ round, number: index + 1 }));
  const shown = all ? numbered : numbered.slice(-ROUNDS_SHOWN);
  return (
    <div className="gate-history-block">
      <ol className="gate-history small" aria-label="Earlier rounds">
        {shown.map(({ round, number }) => (
          <li key={number}>
            Round {number}: <b>{roundText(awaiting, round)}</b>
            {round.reason === undefined ? null : (
              <>
                {' — '}
                <q>{round.reason}</q>
              </>
            )}
          </li>
        ))}
      </ol>
      {rounds.length > ROUNDS_SHOWN ? (
        <button type="button" className="gate-more" onClick={() => setAll(!all)}>
          {all ? 'Show recent rounds' : `Show all ${rounds.length} rounds`}
        </button>
      ) : null}
    </div>
  );
}
