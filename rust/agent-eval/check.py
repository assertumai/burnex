#!/usr/bin/env python3
"""Проверка задания агента на настоящем контракте пакета.

Вызов: check.py <рабочая папка> <задание>
Собирает пакет командой Burnex, запускает его команду на заготовленных ответах
и сверяет запросы, которые сделал пакет, и его ответ с ожидаемыми.
"""
import json
import os
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
BURNEX = HERE.parent / "target/release/burnex"


def fail(message):
    print(f"FAIL: {message}")
    sys.exit(1)


def burnex(workspace, *args):
    env = dict(os.environ, BURNEX_HOME=str(workspace / "home"))
    return subprocess.run([str(BURNEX), *args], cwd=workspace, capture_output=True, text=True, env=env, timeout=300)


def main():
    workspace, task = pathlib.Path(sys.argv[1]).resolve(), sys.argv[2]
    spec = json.loads((HERE / "tasks" / f"{task}.json").read_text())
    package = spec["package"]

    build = burnex(workspace, "package", "build", package)
    if build.returncode:
        fail("пакет не собрался\n" + (build.stdout + build.stderr)[-4000:])
    # Данные пакета между проверками не переносятся: каждая проверка начинает с пустого хранилища.
    stored = workspace / "home/kernel/store" / f"{package}.json"
    stored.unlink(missing_ok=True)

    for index, case in enumerate(spec["cases"], 1):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as answers:
            json.dump(case["answers"], answers)
        payload = json.dumps(case["input"], ensure_ascii=False)
        done = burnex(workspace, "package", "mock", package, spec["command"], payload, answers.name)
        lines = [line for line in done.stdout.splitlines() if line.strip()]
        if not lines:
            fail(f"случай {index}: запуск ничего не напечатал\n{done.stderr[-2000:]}")
        report = json.loads(lines[-1])
        label = f"случай {index} ({case['name']})"

        if "expect_error_contains" in case:
            if report["ok"]:
                fail(f"{label}: ожидалась ошибка, получен ответ {report['output']}")
            if case["expect_error_contains"] not in report["error"]:
                fail(f"{label}: в ошибке нет текста «{case['expect_error_contains']}»: {report['error']}")
        else:
            if not report["ok"]:
                fail(f"{label}: команда вернула ошибку: {report['error']}")
            try:
                output = json.loads(report["output"])
            except json.JSONDecodeError:
                fail(f"{label}: ответ не JSON: {report['output']}")
            if output != case["expect_output"]:
                fail(f"{label}: ответ не совпал\nожидалось: {json.dumps(case['expect_output'], ensure_ascii=False)}\nполучено:  {json.dumps(output, ensure_ascii=False)}")

        if report["requests"] != case["expect_requests"]:
            fail(f"{label}: запросы не совпали\nожидалось: {json.dumps(case['expect_requests'], ensure_ascii=False)}\nполучено:  {json.dumps(report['requests'], ensure_ascii=False)}")

    print(f"PASS: {task}, случаев {len(spec['cases'])}")


main()
