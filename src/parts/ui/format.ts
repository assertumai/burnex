/**
 * Форматирование величин для витрины.
 *
 * Модуль общий с демоном не потому, что демон им пользуется, а потому, что
 * правила здесь — чистые функции без React и без `window`, и только так их
 * достаёт обычный тест: браузерного окружения в проекте нет, и всё, что
 * осталось внутри компонентов, проверяется человеком глазами. Тот же довод,
 * по которому здесь же живут `routes.ts` и `grouping.ts`.
 *
 * Прочерк вместо нуля на месте несообщённого значения — то же правило, что и
 * в `burnex usage` (`src/parts/pipeline/commands/usage.ts`): несообщённая бэкендом
 * цена, показанная как `$0.00`, врёт о расходе, а прочерк — честно говорит
 * «неизвестно».
 */

const DASH = '—';

export function fmtTokens(value: number | null | undefined): string {
  if (value === null || value === undefined) return DASH;
  if (value >= 1e6) return `${Number.isInteger(value / 1e6) ? value / 1e6 : (value / 1e6).toFixed(1)}M`;
  if (value >= 1e3) return `${Number.isInteger(value / 1e3) ? value / 1e3 : (value / 1e3).toFixed(1)}k`;
  return String(value);
}

/**
 * Длительность двумя старшими единицами.
 *
 * Округление идёт один раз — до секунд, целиком, — а разряды считаются уже из
 * округлённого. Округляя каждый разряд по отдельности, легко получить «52м
 * 60с»: 3 179 600 мс это 52 минуты и 59.6 секунды, и честные по отдельности
 * разряды складываются в число, которого на часах не бывает.
 */
export function fmtDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return DASH;

  const total = Math.round(ms / 1000);
  if (total >= 3600) {
    const hours = Math.floor(total / 3600);
    const minutes = Math.round((total % 3600) / 60);
    // Минуты округлены вверх до целого часа: разряд переносится, а не показывается.
    if (minutes === 60) return `${hours + 1}h`;
    return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
  }
  if (total >= 60) {
    const minutes = Math.floor(total / 60);
    const seconds = total % 60;
    return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
  }
  return `${total}s`;
}

/**
 * Отрезок исполнения работы или шага: у завершённого — фактическая
 * длительность, у идущего — сколько он идёт к моменту `now`.
 *
 * Это не `wallclock` из сводки расхода: там сложенное время попыток, за
 * которое платят, здесь — отрезок часов от начала до конца, в который входят
 * и ожидания, и промежутки между попытками. Обе величины показываются рядом:
 * одна другую не заменяет.
 *
 * `undefined` — «начала нет», то есть работа ещё не начиналась: прочерк
 * длительности здесь врал бы о том, что отрезок известен и пуст.
 */
export function fmtSpan(
  startedAt: string | undefined,
  finishedAt: string | undefined,
  now: number = Date.now(),
): string | undefined {
  if (startedAt === undefined) return undefined;
  const start = new Date(startedAt).getTime();
  if (Number.isNaN(start)) return undefined;

  // Часы витрины и часы прогона — разные; отрицательный отрезок не показываем.
  if (finishedAt === undefined) return `running ${fmtDuration(Math.max(0, now - start))}`;

  const end = new Date(finishedAt).getTime();
  if (Number.isNaN(end)) return undefined;
  return fmtDuration(Math.max(0, end - start));
}

export function fmtMoney(usd: number | null | undefined): string {
  if (usd === null || usd === undefined) return DASH;
  return `$${usd.toFixed(Math.abs(usd) >= 1 ? 2 : 4)}`;
}

/**
 * Сумма с пометкой источника: оценка по каталогу и смесь с ней печатаются
 * с `≈` — тем же знаком, что в `burnex usage`. Без источника (прогон
 * прежней формы) цена сообщённая.
 */
export function fmtCost(usd: number | null | undefined, source?: string): string {
  const text = fmtMoney(usd);
  return text === DASH || (source !== 'catalog' && source !== 'mixed') ? text : `≈${text}`;
}

/**
 * Подсказка к метке: источник и дата прейскуранта; для сообщённой цены её нет.
 * Текст английский: его читает человек в браузере (`ui/src/components/Cost.tsx`).
 */
export function costTitle(source?: string, asOf?: string): string | undefined {
  if (source !== 'catalog' && source !== 'mixed') return undefined;
  const what =
    source === 'catalog'
      ? 'Estimated from the price catalog'
      : 'Mixed: reported price plus a price-catalog estimate';
  return asOf === undefined ? what : `${what} as of ${asOf}`;
}

export function fmtBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

export function fmtTime(iso: string | undefined): string {
  if (iso === undefined) return DASH;
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? DASH : date.toLocaleString('en-GB');
}

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

/**
 * Момент относительно `now`: «just now», «5m ago», «3h ago», «2d ago», а
 * будущий — «in 5m». Старше месяца — датой: «40d ago» уже не говорит, когда
 * это было. Разряд округляется вниз: «59m ago» не превращается в «1h ago»
 * раньше, чем час действительно прошёл.
 *
 * Относительное время — для взгляда; точный момент рядом с ним обязан
 * оставаться доступным (`fmtTime` подсказкой и атрибутом `datetime`).
 */
export function fmtRelative(iso: string | undefined, now: number = Date.now()): string {
  if (iso === undefined) return DASH;
  const date = new Date(iso);
  const at = date.getTime();
  if (Number.isNaN(at)) return DASH;

  const diff = now - at;
  const span = Math.abs(diff);
  if (span < 45_000) return 'just now';
  if (span >= 30 * DAY_MS) {
    return date.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' });
  }
  const amount =
    span < HOUR_MS
      ? `${Math.max(1, Math.floor(span / MINUTE_MS))}m`
      : span < DAY_MS
        ? `${Math.floor(span / HOUR_MS)}h`
        : `${Math.floor(span / DAY_MS)}d`;
  return diff >= 0 ? `${amount} ago` : `in ${amount}`;
}

/**
 * «1 run», «2 runs» — число с существительным в нужном числе. Переехало из
 * `Runs.tsx`: подтверждению группового удаления нужна та же форма, что и
 * полосе расхождения версий, а проверить её тестом можно только здесь.
 */
export function pluralRuns(count: number): string {
  return `${count} ${count === 1 ? 'run' : 'runs'}`;
}
