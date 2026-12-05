#!/usr/bin/env node
import { colorEnabled } from './kernel/cli/color.js';
import { run } from './parts/cli/main.js';

/**
 * Прочитать стандартный ввод целиком. Интерактивный терминал (нет ни файла,
 * ни конвейера на входе) не блокируется — TTY не пришлёт `end` до Ctrl+D, и
 * команда, которой ввод не подан вовсе, обязана отказать разбором пустого
 * значения, а не зависнуть в ожидании.
 */
function readStdin(): Promise<string> {
  if (process.stdin.isTTY === true) return Promise.resolve('');
  return new Promise((resolvePromise, reject) => {
    const chunks: Buffer[] = [];
    process.stdin.on('data', (chunk: Buffer) => chunks.push(chunk));
    process.stdin.on('end', () => resolvePromise(Buffer.concat(chunks).toString('utf8')));
    process.stdin.on('error', reject);
  });
}

/**
 * Писатель в поток, переживающий закрытый читателем конвейер (`burnex status
 * | head -2`). Без обработчика `EPIPE` всплывает необработанным событием
 * `error` и роняет процесс трассировкой. Завершать процесс на нём нельзя:
 * `burnex run … | head` оборвал бы прогон без уборки — сервисов, деревьев,
 * записи исхода. Поэтому вывод в закрытый поток просто прекращается, а команда
 * доходит до конца со своим кодом возврата.
 */
function pipeSafeWriter(stream: NodeJS.WriteStream): (line: string) => void {
  let closed = false;
  stream.on('error', (error: NodeJS.ErrnoException) => {
    if (error.code !== 'EPIPE') throw error;
    closed = true;
  });
  return (line) => {
    if (!closed) stream.write(`${line}\n`);
  };
}

process.exitCode = await run(process.argv.slice(2), {
  out: pipeSafeWriter(process.stdout),
  err: pipeSafeWriter(process.stderr),
  cwd: process.cwd(),
  color: { out: colorEnabled(process.stdout), err: colorEnabled(process.stderr) },
  readStdin,
});
