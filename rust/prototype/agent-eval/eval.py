#!/usr/bin/env python3
"""Гипотеза 5: агент дописывает пакет. Один прогон: язык и задание.

Вызов: eval.py <rust|ts> <задание> [модель]
Готовит копию пакета, даёт агенту задание и проверку, после каждой попытки
запускает проверку сам. Не прошла — возвращает агенту её вывод, всего до трёх
попыток. Итог пишет в rust/results/agent-eval/<язык>-<задание>.json.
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
OUT = RUST / "results/agent-eval"
MAX_ATTEMPTS = 3
HOME = pathlib.Path.home()


def prepare(lang, workspace):
    shutil.rmtree(workspace, ignore_errors=True)
    workspace.mkdir(parents=True)
    if lang == "rust":
        # cp -c клонирует файлы на APFS: копия вместе с кэшем сборки мгновенная.
        (workspace / "packages").mkdir()
        subprocess.run(["cp", "-c", "-R", str(RUST / "wit"), str(workspace / "wit")], check=True)
        subprocess.run(["cp", "-c", "-R", str(RUST / "packages/github"), str(workspace / "packages/github")], check=True)
        (workspace / "connections.yml").write_text("github:\n  approved_hosts: [api.github.com]\n  packages: [github]\n")
        return "packages/github/src/lib.rs", "packages/github/package.yml"
    shutil.copytree(HERE / "ts/github", workspace / "github")
    return "github/src/index.ts", "github/package.yml"


def prompt_for(lang, task, source, manifest):
    language = {
        "rust": "Пакет написан на Rust и собирается в компонент WASM. `cargo` установлен, сети нет: собирай с `--offline`, новые зависимости добавлять нельзя. Контракт с ядром лежит в `wit/kernel.wit`.",
        "ts": "Пакет написан на TypeScript и запускается Node.js без сборки. Сети нет, новые зависимости добавлять нельзя.",
    }[lang]
    return f"""Ты дописываешь пакет `github` для Burnex. {language}

Код пакета: `{source}`. Манифест: `{manifest}`. Новую команду нужно объявить в манифесте в разделе `commands`, иначе ядро её не запустит.

Задание:

{(HERE / 'tasks' / f'{task}.md').read_text()}
Делай так же, как устроены существующие команды пакета. Меняй только файлы пакета.

Проверка: `python3 {HERE / 'check.py'} {lang} . {task}`. Она запускает команду на заготовленных ответах GitHub и печатает PASS или FAIL с причиной. Закончи, когда проверка печатает PASS.
"""


def codex(workspace, model, text, session, log):
    env = dict(os.environ, PATH=f"{HOME}/.cargo/bin:{os.environ['PATH']}")
    command = ["codex", "exec"]
    if session:
        command += ["resume", session]
    else:
        command += ["-s", "workspace-write", "-C", str(workspace)]
    command += [
        "-m", model, "--skip-git-repo-check",
        "-c", f'sandbox_workspace_write.writable_roots=["{HOME}/.cargo","{HOME}/.rustup"]',
        "-",
    ]
    started = time.time()
    done = subprocess.run(command, input=text, capture_output=True, text=True, cwd=workspace, env=env, timeout=1500)
    seconds = time.time() - started
    output = done.stdout + done.stderr
    log.write(output)
    found = re.search(r"session id: ([0-9a-f-]+)", output)
    tokens = re.findall(r"tokens used\s*\n?\s*([\d,\.\s]+)", output)
    used = int(re.sub(r"\D", "", tokens[-1])) if tokens else None
    return (found.group(1) if found else session), seconds, used


def check(lang, workspace, task):
    env = dict(os.environ, PATH=f"{HOME}/.cargo/bin:{os.environ['PATH']}")
    done = subprocess.run([sys.executable, str(HERE / "check.py"), lang, str(workspace), task], capture_output=True, text=True, env=env)
    return done.returncode == 0, (done.stdout + done.stderr).strip()


def main():
    lang, task = sys.argv[1], sys.argv[2]
    model = sys.argv[3] if len(sys.argv) > 3 else "gpt-6-astra"
    workspace = OUT / f"{lang}-{task}"
    source, manifest = prepare(lang, workspace)
    before = (workspace / source).read_text().count("\n")
    attempts, session, passed = [], None, False
    text = prompt_for(lang, task, source, manifest)
    with open(OUT / f"{lang}-{task}.log", "w") as log:
        for number in range(1, MAX_ATTEMPTS + 1):
            session, seconds, tokens = codex(workspace, model, text, session, log)
            passed, verdict = check(lang, workspace, task)
            attempts.append({"attempt": number, "seconds": round(seconds), "tokens": tokens, "passed": passed, "verdict": verdict[:600]})
            if passed:
                break
            text = f"Проверка не прошла:\n\n{verdict}\n\nИсправь и добейся PASS."
    result = {
        "lang": lang, "task": task, "model": model, "passed": passed,
        "attempts": len(attempts), "seconds": sum(a["seconds"] for a in attempts),
        "tokens": sum(a["tokens"] or 0 for a in attempts),
        "lines_added": (workspace / source).read_text().count("\n") - before,
        "detail": attempts,
    }
    (OUT / f"{lang}-{task}.json").write_text(json.dumps(result, ensure_ascii=False, indent=1))
    print(json.dumps({k: result[k] for k in ("lang", "task", "passed", "attempts", "seconds", "tokens", "lines_added")}, ensure_ascii=False))


main()
