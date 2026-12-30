// Пакет github на TypeScript: тот же клиент и те же команды, что у пакета на
// Rust в `rust/packages/github`. Токена здесь нет: пакет называет подключение,
// заголовок авторизации подставляет ядро.

export interface Request {
  method: string;
  url: string;
  headers: [string, string][];
  body?: string;
}

export interface Response {
  status: number;
  body: string;
}

/** Единственный путь пакета в сеть. */
export interface Kernel {
  fetch(connection: string, req: Request): Response;
}

export interface Pr {
  number: number;
  url: string;
  title: string;
  repo: string;
  role: string;
}

const API = "https://api.github.com";
const VERSION = "0.2.0";

type Json = any;

function api(kernel: Kernel, method: string, path: string, body?: Json): Json {
  const response = kernel.fetch("github", {
    method,
    url: `${API}${path}`,
    headers: [["accept", "application/vnd.github+json"]],
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  let parsed: Json = null;
  try {
    parsed = JSON.parse(response.body);
  } catch {
    parsed = null;
  }
  if (response.status >= 400) {
    const message = typeof parsed?.message === "string" ? parsed.message : "без пояснения";
    throw new Error(`GitHub ответил ${response.status} на ${method} ${path}: ${message}`);
  }
  return parsed;
}

function text(value: Json, key: string): string {
  return typeof value?.[key] === "string" ? value[key] : "";
}

export function whoami(kernel: Kernel): string {
  return text(api(kernel, "GET", "/user"), "login");
}

export function myPulls(kernel: Kernel): Pr[] {
  const pulls: Pr[] = [];
  for (const [role, filter] of [["author", "author:@me"], ["review", "review-requested:@me"]]) {
    const found = api(kernel, "GET", `/search/issues?q=is:pr+is:open+${filter}&per_page=50`);
    for (const item of found?.items ?? []) {
      const url = text(item, "html_url");
      if (pulls.some((known) => known.url === url)) continue;
      pulls.push({
        number: item.number ?? 0,
        url,
        title: text(item, "title"),
        repo: text(item, "repository_url").replace(`${API}/repos/`, ""),
        role,
      });
    }
  }
  return pulls;
}

export function createBranch(kernel: Kernel, repo: string, name: string, base: string): string {
  const head = api(kernel, "GET", `/repos/${repo}/git/ref/heads/${base}`);
  const sha = text(head?.object, "sha");
  api(kernel, "POST", `/repos/${repo}/git/refs`, { ref: `refs/heads/${name}`, sha });
  return sha;
}

export function putFile(kernel: Kernel, repo: string, branch: string, path: string, content: string, message: string): string {
  const encoded = Buffer.from(content, "utf8").toString("base64");
  const done = api(kernel, "PUT", `/repos/${repo}/contents/${path}`, { message, content: encoded, branch });
  return text(done?.commit, "sha");
}

export function createPr(kernel: Kernel, repo: string, title: string, head: string, base: string): Pr {
  const made = api(kernel, "POST", `/repos/${repo}/pulls`, { title, head, base });
  return { number: made?.number ?? 0, url: text(made, "html_url"), title: text(made, "title"), repo, role: "author" };
}

export function closePr(kernel: Kernel, repo: string, number: number): void {
  api(kernel, "PATCH", `/repos/${repo}/pulls/${number}`, { state: "closed" });
}

export function deleteBranch(kernel: Kernel, repo: string, name: string): void {
  api(kernel, "DELETE", `/repos/${repo}/git/refs/heads/${name}`);
}

function parseInput(input: string): Json {
  try {
    return JSON.parse(input);
  } catch (error) {
    throw new Error(`вход не JSON: ${(error as Error).message}`);
  }
}

/** Команды пакета. Ошибка — исключение с понятным текстом. */
export function run(kernel: Kernel, command: string, input: string): string {
  switch (command) {
    case "whoami":
      return whoami(kernel);
    case "version":
      return VERSION;
    case "pulls":
      return JSON.stringify(myPulls(kernel));
    case "push": {
      const args = parseInput(input);
      const [repo, branch, base] = [text(args, "repo"), text(args, "branch"), text(args, "base")];
      createBranch(kernel, repo, branch, base);
      putFile(kernel, repo, branch, text(args, "path"), text(args, "content"), text(args, "title"));
      return JSON.stringify(createPr(kernel, repo, text(args, "title"), branch, base));
    }
    case "cleanup": {
      const args = parseInput(input);
      const repo = text(args, "repo");
      closePr(kernel, repo, args.number ?? 0);
      deleteBranch(kernel, repo, text(args, "branch"));
      return "PR закрыт, ветка удалена";
    }
    default:
      throw new Error(`неизвестная команда ${command}`);
  }
}
