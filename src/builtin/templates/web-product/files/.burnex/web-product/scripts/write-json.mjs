// Записать структурированный выход агента файлами JSON рабочего дерева:
// input { files: [{ path, value }] }. Схему выхода уже проверил движок —
// здесь только запись, чтобы данные жили в продукте, а не в журнале.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

const input = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
for (const file of input.files ?? []) {
  mkdirSync(dirname(file.path), { recursive: true });
  writeFileSync(file.path, `${JSON.stringify(file.value, null, 2)}\n`);
  console.log(`записан ${file.path}`);
}
