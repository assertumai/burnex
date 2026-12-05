#!/usr/bin/env node
// Прогнать собранные тестовые файлы много раз подряд — на тихой машине и под
// искусственной нагрузкой — и свести, какие тесты хоть раз упали. Нужен, чтобы
// отличить честный зелёный от зелёного «повезло со временем»: тест, который
// ждёт фиксированную паузу вместо условия, проходит в одиночку и падает, когда
// рядом собирается что-то ещё.
//
//   node scripts/stress-tests.mjs [--runs N] [--load K] [--pattern RE] [--keep-going] <файл.test.js>...
//
// --runs N     сколько раз прогнать каждый файл (по умолчанию 10);
// --load K     сколько процессов-жгунов крутить рядом (по умолчанию 0; не больше
//              числа ядер — машина может быть общей);
// --pattern RE передаётся в `node --test --test-name-pattern`.
//
// Жгуны снимаются при любом исходе: обычный конец, исключение, Ctrl-C.

import { spawn } from 'node:child_process';
import { availableParallelism, loadavg } from 'node:os';

const args = process.argv.slice(2);
let runs = 10;
let load = 0;
let pattern;
const files = [];
for (let i = 0; i < args.length; i += 1) {
  const arg = args[i];
  if (arg === '--runs') runs = Number(args[++i]);
  else if (arg === '--load') load = Number(args[++i]);
  else if (arg === '--pattern') pattern = args[++i];
  else if (arg === '--help' || arg === '-h') {
    process.stdout.write('использование: node scripts/stress-tests.mjs [--runs N] [--load K] [--pattern RE] <файл.test.js>...\n');
    process.exit(0);
  } else files.push(arg);
}
if (files.length === 0 || !Number.isInteger(runs) || runs < 1 || !Number.isInteger(load) || load < 0) {
  process.stderr.write('stress-tests: нужен хотя бы один файл, --runs ≥ 1 и --load ≥ 0\n');
  process.exit(2);
}
if (load > availableParallelism()) {
  process.stderr.write(`stress-tests: --load ${load} больше числа ядер (${availableParallelism()})\n`);
  process.exit(2);
}

const burners = [];
function stopBurners() {
  for (const child of burners.splice(0)) {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  }
}
process.on('exit', stopBurners);
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    stopBurners();
    process.exit(130);
  });
}
for (let i = 0; i < load; i += 1) {
  burners.push(spawn(process.execPath, ['-e', 'for(;;){}'], { stdio: 'ignore' }));
}

/** Один прогон файла: имена упавших и прошедших тестов из TAP. */
function runOnce(file) {
  return new Promise((resolve) => {
    const testArgs = ['--test', '--test-reporter=tap'];
    if (pattern !== undefined) testArgs.push('--test-name-pattern', pattern);
    testArgs.push(file);
    const child = spawn(process.execPath, testArgs, { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (chunk) => (out += chunk));
    child.stderr.on('data', () => {});
    child.on('close', (code) => {
      const passed = [];
      const failed = [];
      for (const line of out.split('\n')) {
        const match = /^\s*(not ok|ok) \d+ - (.*?)(?: # (?:SKIP|TODO).*)?$/.exec(line);
        if (match === null || / # (SKIP|TODO)/.test(line)) continue;
        (match[1] === 'ok' ? passed : failed).push(match[2]);
      }
      resolve({ code, passed, failed });
    });
  });
}

const started = Date.now();
let anyFailure = false;
try {
  for (const file of files) {
    const failures = new Map();
    let failedRuns = 0;
    let total = 0;
    for (let run = 1; run <= runs; run += 1) {
      const result = await runOnce(file);
      total = Math.max(total, result.passed.length + result.failed.length);
      for (const name of result.failed) failures.set(name, (failures.get(name) ?? 0) + 1);
      if (result.code !== 0) failedRuns += 1;
      process.stderr.write(result.code === 0 ? '.' : 'F');
    }
    process.stderr.write('\n');
    anyFailure ||= failedRuns > 0;
    process.stdout.write(`${file}: ${runs - failedRuns}/${runs} прогонов зелёные (тестов в прогоне: ${total}, жгунов: ${load})\n`);
    for (const [name, count] of [...failures].sort((a, b) => b[1] - a[1])) {
      process.stdout.write(`  ${count}/${runs}  ${name}\n`);
    }
  }
} finally {
  stopBurners();
}
const [one] = loadavg();
process.stdout.write(`за ${Math.round((Date.now() - started) / 1000)} с; load average сейчас ${one.toFixed(1)}\n`);
process.exit(anyFailure ? 1 : 0);
