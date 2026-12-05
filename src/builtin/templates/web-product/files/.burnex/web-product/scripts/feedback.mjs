// Дописать решение человека в журнал обратной связи рабочего дерева:
// следующий проход цикла читает его файлом — опубликованный выход работы
// между проходами сбрасывается. input { path, stage, decision }.
import { appendFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { dirname } from 'node:path';

const { path, stage, decision } = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
mkdirSync(dirname(path), { recursive: true });
const round = process.env.BURNEX_LOOP_ITERATION ?? '1';
const reason = typeof decision?.reason === 'string' && decision.reason.trim() !== '' ? decision.reason.trim() : '(no comment given)';
appendFileSync(
  path,
  `${existsSync(path) ? '\n' : '# Owner feedback\n\nNewest last. Address the newest entry; do not undo earlier ones.\n\n'}` +
    `## ${stage}, round ${round}: ${decision?.outcome ?? 'unknown'}\n\n${reason}\n`,
);
console.log(`${path}: ${stage}, проход ${round} — ${decision?.outcome}`);
