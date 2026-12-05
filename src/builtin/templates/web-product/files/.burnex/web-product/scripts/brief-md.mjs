// Бриф продукта из структурированного выхода концепции — Markdown для
// гейта и контекст для следующих работ; заголовок продукта становится
// описанием прогона в витрине. input { brief, path }.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

const { brief, path } = JSON.parse(readFileSync(process.env.BURNEX_INPUT, 'utf8'));
const list = (items) => (items ?? []).map((item) => `- ${item}`).join('\n');
const text = [
  `# ${brief.title}`,
  '',
  `> ${brief.pitch}`,
  '',
  `**Slug:** \`${brief.slug}\` · **Kind:** ${brief.kind}`,
  '',
  '## Audience',
  '',
  brief.audience,
  '',
  '## Core loop',
  '',
  brief.core_loop,
  '',
  '## Key screens',
  '',
  list(brief.screens.map((screen) => `**${screen.id}** — ${screen.purpose}`)),
  '',
  '## Success criteria',
  '',
  list(brief.success_criteria),
  '',
  '## Risks',
  '',
  list(brief.risks.map((risk) => `${risk.risk} — *${risk.mitigation}*`)),
  '',
  '## Out of scope',
  '',
  list(brief.out_of_scope),
  '',
].join('\n');

mkdirSync(dirname(path), { recursive: true });
writeFileSync(path, text);
console.log(`записан ${path}`);

if (process.env.BURNEX_BIN !== undefined) {
  execFileSync(process.execPath, [process.env.BURNEX_BIN, 'data', '--run', 'set', 'description', `${brief.title} — ${brief.pitch}`], {
    stdio: 'inherit',
  });
}
