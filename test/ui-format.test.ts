import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  costTitle,
  fmtBytes,
  fmtCost,
  fmtDuration,
  fmtMoney,
  fmtRelative,
  fmtSpan,
  fmtTokens,
  pluralRuns,
} from '../src/parts/ui/format.js';

describe('ui-format: длительность', () => {
  it('не показывает разрядов, которых на часах не бывает', () => {
    // Разряды, округлённые порознь, складываются в «52м 60с»: 3 179 600 мс —
    // это 52 минуты и 59.6 секунды, и каждый разряд по отдельности честен.
    assert.equal(fmtDuration(3_179_600), '53m');
    // То же на границе часа: 1 час 59 минут 59 секунд.
    assert.equal(fmtDuration(7_199_000), '2h');
  });

  it('старший разряд без младшего не тянет за собой ноль', () => {
    assert.equal(fmtDuration(3_600_000), '1h');
    assert.equal(fmtDuration(60_000), '1m');
  });

  it('считает двумя старшими разрядами', () => {
    assert.equal(fmtDuration(3_179_000), '52m 59s');
    assert.equal(fmtDuration(4_920_000), '1h 22m');
    assert.equal(fmtDuration(1_000), '1s');
  });

  it('несообщённая длительность — прочерк, а не ноль', () => {
    assert.equal(fmtDuration(undefined), '—');
    assert.equal(fmtDuration(null), '—');
    assert.equal(fmtDuration(0), '0s');
  });
});

describe('ui-format: величины расхода', () => {
  it('несообщённое значение отличимо от нуля', () => {
    assert.equal(fmtTokens(undefined), '—');
    assert.equal(fmtMoney(null), '—');
    assert.equal(fmtTokens(0), '0');
    assert.equal(fmtMoney(0), '$0.0000');
  });

  it('крупные числа сокращаются, мелкие деньги показываются точнее', () => {
    assert.equal(fmtTokens(2_000_000), '2M');
    assert.equal(fmtTokens(2_500), '2.5k');
    assert.equal(fmtMoney(1.5), '$1.50');
    assert.equal(fmtMoney(0.0123), '$0.0123');
  });

  it('размер файла растёт единицами, а не порядками', () => {
    assert.equal(fmtBytes(512), '512 B');
    assert.equal(fmtBytes(2048), '2.0 KB');
    assert.equal(fmtBytes(3 * 1024 * 1024), '3.0 MB');
  });
});

describe('ui-format: отрезок исполнения', () => {
  const START = '2026-08-01T00:00:00.000Z';
  const NOW = Date.parse('2026-08-01T00:05:00.000Z');

  it('у завершённого — фактическая длительность, у идущего — сколько идёт', () => {
    assert.equal(fmtSpan(START, '2026-08-01T00:02:00.000Z', NOW), '2m');
    assert.equal(fmtSpan(START, undefined, NOW), 'running 5m');
  });

  it('без начала отрезка нет вовсе: работа ещё не начиналась', () => {
    assert.equal(fmtSpan(undefined, undefined, NOW), undefined);
    assert.equal(fmtSpan(undefined, '2026-08-01T00:02:00.000Z', NOW), undefined);
  });

  it('расходящиеся часы витрины и прогона не дают отрицательного отрезка', () => {
    assert.equal(fmtSpan('2026-08-01T00:10:00.000Z', undefined, NOW), 'running 0s');
  });

  it('нечитаемое время — не отрезок, а его отсутствие', () => {
    assert.equal(fmtSpan('не время', undefined, NOW), undefined);
    assert.equal(fmtSpan(START, 'не время', NOW), undefined);
  });
});

describe('ui-format: число «run»', () => {
  it('единственное число только у единицы', () => {
    assert.equal(pluralRuns(1), '1 run');
    assert.equal(pluralRuns(2), '2 runs');
    assert.equal(pluralRuns(5), '5 runs');
    assert.equal(pluralRuns(0), '0 runs');
  });

  it('11 и 21 — множественное: английское число не смотрит на последнюю цифру', () => {
    assert.equal(pluralRuns(11), '11 runs');
    assert.equal(pluralRuns(21), '21 runs');
    assert.equal(pluralRuns(111), '111 runs');
  });
});

describe('ui-format: цена с пометкой источника', () => {
  it('оценка и смесь получают ≈, сообщённая цена и прежняя форма — нет', () => {
    assert.equal(fmtCost(1.5, 'catalog'), '≈$1.50');
    assert.equal(fmtCost(0.25, 'mixed'), '≈$0.2500');
    assert.equal(fmtCost(1.5, 'reported'), '$1.50');
    assert.equal(fmtCost(1.5), '$1.50');
  });

  it('неизвестная цена остаётся прочерком без метки', () => {
    assert.equal(fmtCost(null, 'catalog'), '—');
  });

  it('подсказка называет источник и дату, а для сообщённой цены её нет', () => {
    assert.equal(costTitle('catalog', '2026-10-01'), 'Estimated from the price catalog as of 2026-10-01');
    assert.match(costTitle('mixed', '2026-10-01') ?? '', /^Mixed: .* as of 2026-10-01$/);
    assert.equal(costTitle('catalog'), 'Estimated from the price catalog');
    assert.equal(costTitle('reported', '2026-10-01'), undefined);
    assert.equal(costTitle(undefined), undefined);
  });
});

describe('ui-format: момент относительно текущего', () => {
  const NOW = new Date('2026-11-20T12:00:00Z').getTime();
  const ago = (ms: number): string => new Date(NOW - ms).toISOString();

  it('меньше 45 секунд — «just now», в обе стороны', () => {
    assert.equal(fmtRelative(ago(0), NOW), 'just now');
    assert.equal(fmtRelative(ago(44_000), NOW), 'just now');
    assert.equal(fmtRelative(ago(-30_000), NOW), 'just now');
  });

  it('минуты, часы и дни округляются вниз: час не наступает раньше срока', () => {
    assert.equal(fmtRelative(ago(50_000), NOW), '1m ago');
    assert.equal(fmtRelative(ago(5 * 60_000 + 59_000), NOW), '5m ago');
    assert.equal(fmtRelative(ago(59 * 60_000 + 59_000), NOW), '59m ago');
    assert.equal(fmtRelative(ago(60 * 60_000), NOW), '1h ago');
    assert.equal(fmtRelative(ago(23 * 3_600_000 + 59 * 60_000), NOW), '23h ago');
    assert.equal(fmtRelative(ago(3 * 86_400_000), NOW), '3d ago');
  });

  it('будущий момент — «in …»: срок решения ещё впереди', () => {
    assert.equal(fmtRelative(ago(-5 * 60_000), NOW), 'in 5m');
    assert.equal(fmtRelative(ago(-2 * 3_600_000), NOW), 'in 2h');
  });

  it('старше месяца — датой, а не числом дней', () => {
    assert.match(fmtRelative('2026-09-01T10:00:00Z', NOW), /^1 Sept? 2026$/);
  });

  it('нет момента или он не разобран — прочерк', () => {
    assert.equal(fmtRelative(undefined, NOW), '—');
    assert.equal(fmtRelative('не дата', NOW), '—');
  });
});
