import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { installCrashLog, recordCrash, safeArgs, type CrashLogProcess } from '../src/kernel/crashLog.js';
import { tempDir } from './tmp.js';

const NOW = new Date('2026-12-19T12:00:00.000Z');
const HEAD = '2026-12-19T12:00:00.000Z burnex run --env --input (процесс 4242, каталог /work) упал';

class FakeProcess extends EventEmitter {
  readonly pid = 4242;
  // Значения аргументов в журнал не попадают: в них бывают секреты.
  readonly argv = ['node', '/bin/burnex', 'run', 'pipeline.yml', '--env', 'TOKEN=секрет', '--input=key=секрет'];
  cwd(): string {
    return '/work';
  }
}

function bed(): { proc: FakeProcess; file: string; options: { file: string; proc: CrashLogProcess; now: () => Date } } {
  const proc = new FakeProcess();
  // Каталога журнала ещё нет: запись заводит его сама.
  const file = join(tempDir('crash-log-'), '.burnex', 'crash.log');
  return { proc, file, options: { file, proc: proc as unknown as CrashLogProcess, now: () => NOW } };
}

describe('журнал падений', () => {
  it('записывает необработанное исключение с командой, каталогом и стеком', () => {
    const { proc, file, options } = bed();
    installCrashLog(options);
    proc.emit('uncaughtExceptionMonitor', new Error('диск полон'), 'unhandledRejection');

    const text = readFileSync(file, 'utf8');
    assert.ok(text.startsWith(`${HEAD} (unhandledRejection): Error: диск полон\n`), text);
    assert.match(text, /\n\s+at .*\n$/);
  });

  it('дописывает внутреннюю ошибку команды, не стирая прежние записи', () => {
    const { file, options } = bed();
    recordCrash('внутренняя ошибка', 'первая', options);
    recordCrash('внутренняя ошибка', 'вторая', options);

    assert.equal(
      readFileSync(file, 'utf8'),
      `${HEAD} (внутренняя ошибка): первая\n${HEAD} (внутренняя ошибка): вторая\n`,
    );
  });

  it('от командной строки остаются имя команды и имена опций', () => {
    assert.deepEqual(safeArgs(['run', 'p.yml', '--env', 'TOKEN=секрет', '--input=key=секрет', '-q']), ['run', '--env', '--input', '-q']);
    assert.deepEqual(safeArgs(['--version']), ['--version']);
    assert.deepEqual(safeArgs([]), []);
  });

  it('недоступный журнал не бросает', () => {
    const { options } = bed();
    recordCrash('внутренняя ошибка', new Error('x'), { ...options, file: join(tempDir('crash-log-'), '\0', 'crash.log') });
  });
});
