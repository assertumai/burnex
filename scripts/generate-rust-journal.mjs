// Типы журнала прогона для Rust из схем zod (`src/parts/pipeline/run/journal/schema.ts`).
// Пока источник формата — TypeScript, типы Rust не пишутся руками: после правки схем
// запустите `npm run schema:rust` и закоммитьте rust/crates/burnex-journal/src/schema.rs.
// С флагом `--check` файл не пишется, а сверяется: так его проверяет `npm run check`.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { z } from 'zod';

import * as schemas from '../dist/src/parts/pipeline/run/journal/schema.js';
import { JOURNAL_FORMAT } from '../dist/src/parts/pipeline/run/journal/format.js';

const OUT = fileURLToPath(new URL('../rust/crates/burnex-journal/src/schema.rs', import.meta.url));
const KEYWORDS = new Set(['type', 'ref', 'loop', 'match', 'move', 'fn', 'use', 'mod', 'self', 'super', 'struct', 'enum', 'trait', 'impl', 'in', 'as', 'box', 'final', 'override', 'virtual', 'yield', 'async', 'await', 'dyn', 'abstract', 'become', 'do', 'macro', 'priv', 'typeof', 'unsized', 'try', 'gen', 'static', 'const', 'where', 'while', 'for', 'if', 'else', 'let', 'mut', 'pub', 'return', 'true', 'false', 'crate', 'extern', 'unsafe', 'break', 'continue']);

/** Поле, которое старые прогоны писали числом, а читатель TypeScript превращает в пустой список. */
const COUNT_AS_EMPTY_LIST = new Set(['UsageReportJobsValueStepsValue.attempts']);

const strip = ({ $schema: _ignored, ...rest }) => rest;
const canon = (schema) => JSON.stringify(strip(schema));
const camel = (text) => {
  const name = text.split(/[^A-Za-z0-9]+/).filter(Boolean).map((part) => part[0].toUpperCase() + part.slice(1)).join('');
  return /^[0-9]/.test(name) ? `V${name}` : name;
};

const named = new Map();
for (const [name, value] of Object.entries(schemas)) {
  if (!name.endsWith('Schema') || typeof value?.safeParse !== 'function') continue;
  const json = z.toJSONSchema(value, { io: 'output', unrepresentable: 'any' });
  named.set(canon(json), { name: name.slice(0, -'Schema'.length), json: strip(json) });
}

const emitted = new Map();
const DERIVE = '#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]';

function emitEnum(name, values) {
  if (emitted.has(name)) return name;
  const variants = values.map((value) => `    #[serde(rename = ${JSON.stringify(value)})]\n    ${camel(value)},`).join('\n');
  emitted.set(name, `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]\npub enum ${name} {\n${variants}\n}\n`);
  return name;
}

function emitStruct(name, schema, skip = []) {
  if (emitted.has(name)) return name;
  emitted.set(name, '');
  const required = new Set(schema.required ?? []);
  const open = schema.additionalProperties !== false;
  const fields = [];
  for (const [key, property] of Object.entries(schema.properties)) {
    if (skip.includes(key)) continue;
    const { type, nullable } = typeOf(property, name + camel(key));
    const optional = !required.has(key);
    const attrs = [];
    const ident = /^[a-z_][a-z0-9_]*$/.test(key) ? (KEYWORDS.has(key) ? `r#${key}` : key) : camel(key).toLowerCase();
    if (ident !== key && ident !== `r#${key}`) attrs.push(`rename = ${JSON.stringify(key)}`);
    let full = type;
    if (COUNT_AS_EMPTY_LIST.has(`${name}.${key}`)) {
      attrs.push('deserialize_with = "crate::serde_util::list_or_count"');
    } else if (optional && nullable) {
      full = `Option<Option<${type}>>`;
      attrs.push('default', 'skip_serializing_if = "Option::is_none"', 'with = "crate::serde_util::double_option"');
    } else if (optional) {
      full = `Option<${type}>`;
      attrs.push('default', 'skip_serializing_if = "Option::is_none"');
      // Необязательное значение любого вида: явный null остаётся значением, а не пропуском.
      if (type === 'Value') attrs.push('deserialize_with = "crate::serde_util::present"');
    } else if (nullable) {
      full = `Option<${type}>`;
    }
    fields.push(`${attrs.length === 0 ? '' : `    #[serde(${attrs.join(', ')})]\n`}    pub ${ident}: ${full},`);
  }
  if (open) fields.push('    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.\n    #[serde(flatten)]\n    pub rest: IndexMap<String, Value>,');
  emitted.set(name, `${DERIVE}\n${open ? '' : '#[serde(deny_unknown_fields)]\n'}pub struct ${name} {\n${fields.join('\n')}\n}\n`);
  return name;
}

function emitEvents(name, schema) {
  const variants = schema.oneOf.map((variant) => {
    const kind = variant.properties.kind.const;
    const inner = emitStruct(`Ev${camel(kind)}`, variant, ['kind']);
    return `    #[serde(rename = ${JSON.stringify(kind)})]\n    ${camel(kind)}(${inner}),`;
  });
  emitted.set(name, `${DERIVE}\n#[serde(tag = "kind")]\npub enum ${name} {\n${variants.join('\n')}\n}\n`);
  return name;
}

/** Тип Rust для схемы. `hint` — имя для безымянного вложенного типа. */
function typeOf(schema, hint) {
  const known = named.get(canon(schema));
  const name = known?.name ?? hint;
  if (Object.keys(schema).length === 0) return { type: 'Value' };
  if (schema.oneOf) return { type: emitEvents(name, schema) };
  if (schema.anyOf) {
    const rest = schema.anyOf.filter((option) => option.type !== 'null');
    const nullable = rest.length !== schema.anyOf.length;
    if (rest.length === 1) return { type: typeOf(rest[0], hint).type, nullable };
    // Объединение строк (перечень и шаблон) остаётся строкой, прочие объединения — значением.
    return { type: rest.every((option) => option.type === 'string') ? 'String' : 'Value', nullable };
  }
  switch (schema.type) {
    case 'string':
      return { type: schema.enum ? emitEnum(name, schema.enum) : 'String' };
    case 'integer':
      return { type: 'i64' };
    case 'number':
      return { type: 'Number' };
    case 'boolean':
      return { type: schema.const === true ? 'True' : 'bool' };
    case 'array':
      return { type: `Vec<${typeOf(schema.items, `${hint}Item`).type}>` };
    case 'object':
      if (schema.properties) return { type: emitStruct(name, schema) };
      return { type: `IndexMap<String, ${typeOf(schema.additionalProperties, `${hint}Value`).type}>` };
    default:
      throw new Error(`схема не переводится в тип Rust: ${JSON.stringify(schema)}`);
  }
}

for (const { name, json } of named.values()) typeOf(json, name);

const header = `//! Типы журнала прогона. Файл сгенерирован из схем zod командой \`npm run schema:rust\`
//! (scripts/generate-rust-journal.mjs): руками не правится.
//!
//! Строгость та же, что у читателя TypeScript: незнакомое поле отвергается.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::serde_util::True;

/// Версия формата журнала, из которой получены эти типы.
pub const JOURNAL_FORMAT: i64 = ${JOURNAL_FORMAT};

`;
const code = header + [...emitted.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([, text]) => text).join('\n');
if (process.argv.includes('--check')) {
  // Проверка без записи: типы в git обязаны совпадать со схемами.
  if (readFileSync(OUT, 'utf8') !== code) {
    console.error(`${OUT} отстал от схем журнала: запустите npm run schema:rust и закоммитьте результат`);
    process.exit(1);
  }
} else {
  writeFileSync(OUT, code);
  console.log(`сгенерировано: ${OUT} (${emitted.size} типов)`);
}
