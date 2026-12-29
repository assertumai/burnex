import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export const evalDir = () => join(process.env.BURNEX_RUN_DIR, 'eval');
export const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
export const writeJson = (path, value) => writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });

const CODEX_CALLS = new Set(['command_execution', 'mcp_tool_call', 'file_change', 'web_search', 'collab_tool_call']);

/** Размер текста результата: у блоков содержимого Claude — без JSON-обёртки. */
function textBytes(value) {
  if (value === undefined || value === null) return 0;
  if (typeof value === 'string') return Buffer.byteLength(value);
  if (Array.isArray(value)) return value.reduce((sum, part) => sum + textBytes(part?.text ?? JSON.stringify(part)), 0);
  return Buffer.byteLength(JSON.stringify(value));
}

/** Вызовы инструментов сессии по порядку потока: Claude `stream-json` или Codex `--json`. */
export function sessionCalls(log) {
  const calls = new Map();
  for (const line of log.split('\n')) {
    let row;
    try {
      row = JSON.parse(line);
    } catch {
      continue;
    }
    if (row.type === 'assistant') {
      for (const part of row.message?.content ?? []) {
        if (part.type === 'tool_use' && !calls.has(part.id)) {
          calls.set(part.id, { id: part.id, name: part.name, turn: row.message.id, bytes: 0 });
        }
      }
    } else if (row.type === 'user' && Array.isArray(row.message?.content)) {
      for (const part of row.message.content) {
        const call = part.type === 'tool_result' ? calls.get(part.tool_use_id) : undefined;
        if (call !== undefined) call.bytes = textBytes(part.content);
      }
    } else if ((row.type === 'item.started' || row.type === 'item.completed') && CODEX_CALLS.has(row.item?.type)) {
      const { item } = row;
      calls.set(item.id, { id: item.id, name: item.type, turn: null, bytes: textBytes(item.aggregated_output ?? item.result) });
    }
  }
  return [...calls.values()];
}
