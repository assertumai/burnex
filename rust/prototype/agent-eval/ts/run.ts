// Запускает команду пакета на TypeScript на заготовленных ответах вместо сети.
// Печатает тот же отчёт, что `burnex-proto mock` для пакета на Rust.
// Вызов: node run.ts <папка пакета> <команда> <вход> <файл ответов>

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [dir, command, input, answersFile] = process.argv.slice(2);
const answers: { status?: number; body: unknown }[] = JSON.parse(readFileSync(answersFile, "utf8"));
const requests: unknown[] = [];

const kernel = {
  fetch(connection: string, req: { method: string; url: string; body?: string }) {
    if (connection !== "github") throw new Error("пакет не просил это подключение в манифесте");
    if (!req.url.startsWith("https://api.github.com/")) throw new Error("адрес не одобрен для подключения");
    let body: unknown = null;
    try {
      body = req.body === undefined ? null : JSON.parse(req.body);
    } catch {
      body = null;
    }
    requests.push({ method: req.method.toUpperCase(), url: req.url, body });
    const answer = answers.shift();
    if (!answer) throw new Error("заготовленные ответы кончились");
    return { status: answer.status ?? 200, body: JSON.stringify(answer.body) };
  },
};

function declared(): string[] {
  const lines = readFileSync(resolve(dir, "package.yml"), "utf8").split("\n");
  const start = lines.findIndex((line) => line.trim() === "commands:");
  const names: string[] = [];
  for (const line of lines.slice(start + 1)) {
    const match = /^\s+([A-Za-z0-9_-]+):/.exec(line);
    if (!match) break;
    names.push(match[1]);
  }
  return names;
}

let report: object;
try {
  const names = declared();
  if (!names.includes(command)) {
    throw new Error(`у пакета github нет команды ${command}. Объявлены: ${names.join(", ")}`);
  }
  const pkg = await import(pathToFileURL(resolve(dir, "src/index.ts")).href);
  report = { ok: true, output: pkg.run(kernel, command, input), requests };
} catch (error) {
  report = { ok: false, error: (error as Error).message, requests };
}
console.log(JSON.stringify(report));
