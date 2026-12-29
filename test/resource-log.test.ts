import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { appendCapped, formatSample } from '../src/kernel/resourceLog.js';
import { tempDir } from './tmp.js';

describe('журнал ресурсов', () => {
  it('строка называет время, процесс, команду, память и долю ядра за период', () => {
    const line = formatSample(new Date('2026-12-19T12:00:00.000Z'), 4242, 'up', {
      rss: 300 * 1024 * 1024,
      heapUsed: 120 * 1024 * 1024,
      // 2,5 с процессорного времени за 10 с — четверть ядра.
      cpuMicros: 2_500_000,
      elapsedMs: 10_000,
    });
    assert.equal(line, '2026-12-19T12:00:00.000Z процесс 4242 (up): память 300 МБ, куча 120 МБ, ЦПУ 25.0%');
  });

  it('переполненный файл уходит в .1, запись продолжается в новом', () => {
    // Каталога журнала ещё нет: запись заводит его сама.
    const file = join(tempDir('resource-log-'), '.burnex', 'resources.log');
    appendCapped(file, 'первая', 20);
    appendCapped(file, 'вторая', 20);
    appendCapped(file, 'третья', 20);

    assert.equal(readFileSync(`${file}.1`, 'utf8'), 'первая\nвторая\n');
    assert.equal(readFileSync(file, 'utf8'), 'третья\n');
  });

  it('недоступный журнал не бросает', () => {
    appendCapped(join(tempDir('resource-log-'), '\0', 'resources.log'), 'строка');
  });
});
