#!/usr/bin/env python3
"""Агент дописывает пакет на настоящем контракте. Один прогон: одно задание.

Вызов: eval.py <задание> [модель]
Готовит рабочую папку с пакетом и своим домашним каталогом Burnex, даёт агенту
задание и проверку, после каждой попытки запускает проверку сам. Не прошла —
возвращает агенту её вывод, всего до трёх попыток.
Итог пишет в rust/agent-eval/results/<задание>.json.
"""
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
RUST = HERE.parent
OUT = HERE / "results"
BURNEX = RUST / "target/release/burnex"
MAX_ATTEMPTS = 3
HOME = pathlib.Path.home()


def burnex(workspace, *args):
    env = dict(os.environ, BURNEX_HOME=str(workspace / "home"), PATH=f"{HOME}/.cargo/bin:{os.environ['PATH']}")
    done = subprocess.run([str(BURNEX), *args], cwd=workspace, capture_output=True, text=True, env=env)
    if done.returncode:
        raise SystemExit(f"подготовка: burnex {' '.join(args)}\n{done.stdout}{done.stderr}")


def prepare(package, workspace):
    shutil.rmtree(workspace, ignore_errors=True)
    (workspace / "packages").mkdir(parents=True)
    if package == "github":
        # cp -c клонирует файлы на APFS: копия вместе с кэшем сборки мгновенная.
        subprocess.run(["cp", "-c", "-R", str(RUST / "sdk"), str(workspace / "sdk")], check=True)
        subprocess.run(["cp", "-c", "-R", str(RUST / "packages/github"), str(workspace / "packages/github")], check=True)
        burnex(workspace, "package", "add", "packages/github")
        burnex(workspace, "package", "build", "github")
        burnex(workspace, "package", "enable", "github", "--yes")
        burnex(workspace, "connection", "add", "github", "--no-token", "--no-check", "--yes")
    else:
        burnex(workspace, "package", "new", package, "--dir", "packages")
        burnex(workspace, "package", "build", package)
        burnex(workspace, "package", "enable", package, "--yes")
    return f"packages/{package}"


def prompt_for(task, package, folder, workspace):
    guide = f"Как устроен пакет и как добавить команду, сказано в `{folder}/AGENTS.md`." if (workspace / folder / "AGENTS.md").exists() else "Контракт с ядром лежит в `sdk/wit/kernel.wit`."
    return f"""Ты дописываешь пакет `{package}` для Burnex. Пакет написан на Rust, собирается в компонент WASM и работает в песочнице.

Папка пакета: `{folder}`. {guide} Новую команду нужно объявить в `package.yml` в разделе `commands`, иначе ядро её не запустит.

Задание:

{(HERE / 'tasks' / f'{task}.md').read_text()}
Делай так же, как устроены существующие команды пакета. Меняй только файлы пакета. Сети нет: новые зависимости добавлять нельзя.

Проверка: `python3 {HERE / 'check.py'} . {task}`. Она собирает пакет, запускает команду на заготовленных ответах и печатает PASS или FAIL с причиной. Закончи, когда проверка печатает PASS.
"""


def codex(workspace, model, text, session, log):
    env = dict(os.environ, PATH=f"{HOME}/.cargo/bin:{os.environ['PATH']}", BURNEX_HOME=str(workspace / "home"))
    command = ["codex", "exec"]
    if session:
        command += ["resume", session]
    else:
        command += ["-s", "workspace-write", "-C", str(workspace)]
    command += ["-m", model, "--skip-git-repo-check", "-c", f'sandbox_workspace_write.writable_roots=["{HOME}/.cargo","{HOME}/.rustup"]', "-"]
    started = time.time()
    done = subprocess.run(command, input=text, capture_output=True, text=True, cwd=workspace, env=env, timeout=1500)
    output = done.stdout + done.stderr
    log.write(output)
    found = re.search(r"session id: ([0-9a-f-]+)", output)
    tokens = re.findall(r"tokens used\s*\n?\s*([\d,\.\s]+)", output)
    used = int(re.sub(r"\D", "", tokens[-1])) if tokens else None
    return (found.group(1) if found else session), time.time() - started, used


def check(workspace, task):
    env = dict(os.environ, PATH=f"{HOME}/.cargo/bin:{os.environ['PATH']}")
    done = subprocess.run([sys.executable, str(HERE / "check.py"), str(workspace), task], capture_output=True, text=True, env=env)
    return done.returncode == 0, (done.stdout + done.stderr).strip()


def main():
    task = sys.argv[1]
    model = sys.argv[2] if len(sys.argv) > 2 else "gpt-6-astra"
    package = json.loads((HERE / "tasks" / f"{task}.json").read_text())["package"]
    workspace = OUT / task
    folder = prepare(package, workspace)
    source = workspace / folder / "src/lib.rs"
    before = source.read_text().count("\n")
    already, _ = check(workspace, task)
    if already:
        raise SystemExit("проверка проходит до работы агента: задание ничего не проверяет")
    attempts, session, passed = [], None, False
    text = prompt_for(task, package, folder, workspace)
    with open(OUT / f"{task}.log", "w") as log:
        for number in range(1, MAX_ATTEMPTS + 1):
            session, seconds, tokens = codex(workspace, model, text, session, log)
            passed, verdict = check(workspace, task)
            attempts.append({"attempt": number, "seconds": round(seconds), "tokens": tokens, "passed": passed, "verdict": verdict[:600]})
            if passed:
                break
            text = f"Проверка не прошла:\n\n{verdict}\n\nИсправь и добейся PASS."
    result = {
        "task": task, "package": package, "model": model, "passed": passed, "attempts": len(attempts),
        "seconds": sum(a["seconds"] for a in attempts), "tokens": sum(a["tokens"] or 0 for a in attempts),
        "lines_added": source.read_text().count("\n") - before, "detail": attempts,
    }
    (OUT / f"{task}.json").write_text(json.dumps(result, ensure_ascii=False, indent=1))
    print(json.dumps({k: result[k] for k in ("task", "passed", "attempts", "seconds", "tokens", "lines_added")}, ensure_ascii=False))


main()
