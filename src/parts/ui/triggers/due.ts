import { nextOccurrence, type CronMask } from '../../pipeline/domain/trigger/cron.js';

/**
 * Какой момент записи наступил к обороту (`schedule-catchup-and-keep-awake`,
 * «Окно догона: рассматривается только самый поздний момент»). Чистая
 * функция от «сейчас» — оборот проверяется без сна и без часов.
 *
 * Рассматриваются моменты в `(последний рассмотренный, сейчас]`. Из них на
 * запуск идёт только самый поздний, и только если он не старше окна догона;
 * окно `0` — лишь момент текущей минуты. Более ранние поглощаются одной
 * записью. Записи без истории — «рассмотрено по сейчас»: впервые увиденное
 * или изменённое расписание не догоняется.
 */

const MINUTE_MS = 60_000;

export interface DueInput {
  readonly mask: CronMask;
  readonly timezone: string;
  /** Последний рассмотренный момент, мс; нет — истории нет. */
  readonly considered: number | undefined;
  /** Нижняя граница отсчёта — миг включения сервиса: выключенное время не догоняется. */
  readonly floor?: number;
  readonly now: number;
  /** Окно догона, мс; `0` — только текущая минута. */
  readonly windowMs: number;
}

export type DueOutcome =
  /** Ничего не наступило; `considered` — новый рассмотренный рубеж. */
  | { readonly kind: 'none'; readonly considered: number }
  /** Момент к запуску. `catchup` — он раньше текущей минуты (проспан или пропущен простоем). */
  | {
      readonly kind: 'due';
      readonly moment: number;
      readonly catchup: boolean;
      readonly absorbedSince?: number;
      readonly considered: number;
    }
  /** Наступившие моменты старше окна догона: поглощаются без запуска. */
  | { readonly kind: 'missed'; readonly moment: number; readonly absorbedSince?: number; readonly considered: number };

function next(input: DueInput, after: number): number | undefined {
  const found = nextOccurrence(input.mask, input.timezone, after);
  return found.ok ? found.at : undefined;
}

export function dueMoment(input: DueInput): DueOutcome {
  const { now } = input;
  if (input.considered === undefined) return { kind: 'none', considered: now };
  const base = Math.max(input.considered, input.floor ?? Number.NEGATIVE_INFINITY);

  const first = next(input, base);
  if (first === undefined || first > now) return { kind: 'none', considered: now };

  // Перебор от далёкого прошлого не нужен: всё раньше начала окна (с запасом
  // в минуту на округление) поглощается без перечисления.
  const windowStart = input.windowMs === 0 ? now - (now % MINUTE_MS) : now - input.windowMs;
  let latest: number | undefined;
  for (let moment = next(input, Math.max(base, windowStart - MINUTE_MS)); moment !== undefined && moment <= now; moment = next(input, moment)) {
    latest = moment;
  }

  if (latest === undefined || latest < windowStart) {
    // Самый поздний наступивший момент — либо найденный в запасной минуте,
    // либо (окно пусто) первый наступивший: точнее без перебора не назвать.
    const moment = latest ?? first;
    return { kind: 'missed', moment, ...(first < moment ? { absorbedSince: first } : {}), considered: now };
  }

  return {
    kind: 'due',
    moment: latest,
    catchup: now - latest >= MINUTE_MS,
    ...(first < latest ? { absorbedSince: first } : {}),
    considered: latest,
  };
}
