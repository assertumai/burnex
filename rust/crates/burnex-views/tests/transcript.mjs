// Эталон разбора хода агентского шага: `parseTranscript` и `mergeToolOutcomes`
// из сборки Node на текстах из файла (JSON-массив строк).
//
// node transcript.mjs <dist> <файл текстов>  →  JSON-массив { parsed, merged }
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const [dist, textsFile] = process.argv.slice(2);
const { parseTranscript, mergeToolOutcomes } = await import(pathToFileURL(join(dist, 'src/parts/ui/transcript.js')).href);
const out = JSON.parse(readFileSync(textsFile, 'utf8')).map((text) => {
  const parsed = parseTranscript(text);
  return { parsed, merged: mergeToolOutcomes(parsed.entries) };
});
process.stdout.write(JSON.stringify(out));
