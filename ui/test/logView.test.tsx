import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  EMPTY_LOG,
  appendLog,
  findMatches,
  initialStream,
  logText,
  markSpans,
  nearestMatch,
  parseAnsi,
  settleLine,
  stripAnsi,
  windowRange,
  wrapStart,
  WRAP_CHUNK_LINES,
} from '../src/logView';

/**
 * Модель просмотра вывода шага (`ui-dashboard`, «Просмотр вывода шага»):
 * накопление строк, ANSI, поиск и окно показа — без DOM.
 */

const ESC = '\u001b';

describe('вывод шага: накопление строк', () => {
  it('недописанная строка продолжается следующим куском, а не дублируется', () => {
    const first = appendLog(EMPTY_LOG, 'one\ntw');
    assert.deepEqual(first.lines, ['one', 'tw']);
    assert.equal(first.partial, true);

    const second = appendLog(first, 'o\nthree\n');
    assert.deepEqual(second.lines, ['one', 'two', 'three']);
    assert.equal(second.partial, false);
  });

  it('пустой кусок ничего не меняет', () => {
    const buffer = appendLog(EMPTY_LOG, 'a\n');
    assert.equal(appendLog(buffer, ''), buffer);
  });

  it('потолок строк отбрасывает начало и сдвигает номер первой строки', () => {
    const buffer = appendLog(EMPTY_LOG, '1\n2\n3\n4\n5\n', 3);
    assert.deepEqual(buffer.lines, ['3', '4', '5']);
    assert.equal(buffer.first, 3);

    const next = appendLog(buffer, '6\n', 3);
    assert.deepEqual(next.lines, ['4', '5', '6']);
    assert.equal(next.first, 4);
  });

  it('возврат каретки оставляет последний вариант строки, как в терминале', () => {
    assert.equal(settleLine('10%\r50%\r100%'), '100%');
    assert.equal(settleLine('windows line\r'), 'windows line');
    assert.deepEqual(appendLog(EMPTY_LOG, 'a\r\nb\r\n').lines, ['a', 'b']);
  });

  it('текст для буфера обмена — без управляющих последовательностей', () => {
    assert.equal(logText(appendLog(EMPTY_LOG, `${ESC}[31mred${ESC}[0m\nplain\n`)), 'red\nplain');
  });
});

describe('вывод шага: ANSI', () => {
  it('снимает раскраску, движение курсора и заголовок окна', () => {
    assert.equal(stripAnsi(`${ESC}[1;31mfail${ESC}[0m ${ESC}[2Kdone${ESC}]0;title\u0007!`), 'fail done!');
    assert.equal(stripAnsi('plain'), 'plain');
  });

  it('разбирает цвет и начертание в куски', () => {
    assert.deepEqual(parseAnsi(`ok ${ESC}[1;32mpass${ESC}[0m end`), [
      { text: 'ok ' },
      { text: 'pass', fg: 2, bold: true },
      { text: ' end' },
    ]);
  });

  it('яркие цвета — вторая половина палитры; сброс цвета возвращает умолчание', () => {
    assert.deepEqual(parseAnsi(`${ESC}[91mx${ESC}[39my`), [{ text: 'x', fg: 9 }, { text: 'y' }]);
  });

  it('256-цветный и полноцветный текст остаётся цветом по умолчанию, параметры не читаются как стили', () => {
    assert.deepEqual(parseAnsi(`${ESC}[38;5;196mx${ESC}[0m`), [{ text: 'x' }]);
    assert.deepEqual(parseAnsi(`${ESC}[38;2;1;4;3mx`), [{ text: 'x' }]);
  });

  it('строка без ESC — один кусок; пустая — ни одного', () => {
    assert.deepEqual(parseAnsi('plain'), [{ text: 'plain' }]);
    assert.deepEqual(parseAnsi(''), []);
  });
});

describe('вывод шага: поиск', () => {
  const lines = ['alpha Error', `${ESC}[31merror${ESC}[0m again error`, 'nothing'];

  it('ищет по всему выводу без учёта регистра и по видимому тексту', () => {
    const { matches, capped } = findMatches(lines, 'error');
    assert.equal(capped, false);
    assert.deepEqual(matches, [
      { line: 0, start: 6, end: 11 },
      { line: 1, start: 0, end: 5 },
      { line: 1, start: 12, end: 17 },
    ]);
  });

  it('пустой запрос совпадений не даёт', () => {
    assert.deepEqual(findMatches(lines, '').matches, []);
  });

  it('потолок совпадений честно помечен', () => {
    const result = findMatches(['aaaa'], 'a', 2);
    assert.equal(result.matches.length, 2);
    assert.equal(result.capped, true);
  });

  it('новый запрос начинает с совпадения на видимой строке или ниже, а без такого — с последнего', () => {
    const { matches } = findMatches(['x', 'hit', 'x', 'hit', 'x', 'hit'], 'hit');
    assert.equal(nearestMatch(matches, 0), 0);
    assert.equal(nearestMatch(matches, 2), 1);
    assert.equal(nearestMatch(matches, 3), 1);
    // Читатель у конца вывода, ниже совпадений нет: ближайшее — последнее.
    assert.equal(nearestMatch(matches, 6), 2);
  });

  it('подсветка режет кусок по границам совпадения и не теряет цвет строки', () => {
    const spans = markSpans([{ text: 'an error here', fg: 1 }], [{ start: 3, end: 8, current: true }]);
    assert.deepEqual(spans, [
      { text: 'an ', fg: 1 },
      { text: 'error', fg: 1, match: 'current' },
      { text: ' here', fg: 1 },
    ]);
  });

  it('совпадение через границу кусков подсвечено в обоих', () => {
    const spans = markSpans([{ text: 'ab' }, { text: 'cd', fg: 2 }], [{ start: 1, end: 3, current: false }]);
    assert.deepEqual(spans, [
      { text: 'a' },
      { text: 'b', match: 'match' },
      { text: 'c', fg: 2, match: 'match' },
      { text: 'd', fg: 2 },
    ]);
  });
});

describe('вывод шага: окно показа', () => {
  it('отрисовываются только видимые строки с запасом, остальное — отступы', () => {
    const range = windowRange(20_000, 400, 20, 50_000, 30);
    assert.deepEqual(range, { start: 970, end: 1050, padTop: 19_400, padBottom: (50_000 - 1050) * 20 });
  });

  it('короткий вывод отрисован целиком', () => {
    assert.deepEqual(windowRange(0, 400, 20, 5), { start: 0, end: 5, padTop: 0, padBottom: 0 });
  });

  it('с переносом показан хвост, расширяемый кусками; поиск обязан показать свою строку', () => {
    assert.equal(wrapStart(500, 0), 0);
    assert.equal(wrapStart(5_000, 0), 5_000 - WRAP_CHUNK_LINES);
    assert.equal(wrapStart(5_000, 1), 5_000 - 2 * WRAP_CHUNK_LINES);
    assert.equal(wrapStart(5_000, 0, 100), 80);
  });

  it('у упавшего шага первым показан stderr; у прошедшего — stdout', () => {
    assert.equal(initialStream(true, true, true), 'stderr');
    assert.equal(initialStream(false, true, true), 'stdout');
    assert.equal(initialStream(false, true, false), 'stderr');
    assert.equal(initialStream(true, false, true), 'stdout');
  });
});
