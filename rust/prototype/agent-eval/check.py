#!/usr/bin/env python3
"""Проверка задания агента: одна и та же для пакета на Rust и на TypeScript.

Вызов: check.py <rust|ts> <рабочая папка> <задание>
Запускает команду пакета на заготовленных ответах GitHub и сверяет запросы,
которые сделал пакет, и его ответ с ожидаемыми.
"""
import json
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
HOST = HERE.parent / "host/target/release/burnex-proto"


def fail(message):
    print(f"FAIL: {message}")
    sys.exit(1)


def main():
    lang, workspace, task = sys.argv[1], pathlib.Path(sys.argv[2]).resolve(), sys.argv[3]
    spec = json.loads((HERE / "tasks" / f"{task}.json").read_text())

    if lang == "rust":
        build = subprocess.run(
            ["cargo", "build", "--quiet", "--release", "--offline", "--target", "wasm32-wasip2"],
            cwd=workspace / "packages/github", capture_output=True, text=True,
        )
        if build.returncode:
            fail("пакет не собрался\n" + build.stderr[-4000:])

    for index, case in enumerate(spec["cases"], 1):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as answers:
            json.dump(case["answers"], answers)
        payload = json.dumps(case["input"], ensure_ascii=False)
        if lang == "rust":
            command = [str(HOST), "mock", "github", spec["command"], payload, answers.name]
        else:
            command = ["node", str(HERE / "ts/run.ts"), str(workspace / "github"), spec["command"], payload, answers.name]
        done = subprocess.run(command, cwd=workspace, capture_output=True, text=True, timeout=120)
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
            fail(f"{label}: запросы к GitHub не совпали\nожидалось: {json.dumps(case['expect_requests'], ensure_ascii=False)}\nполучено:  {json.dumps(report['requests'], ensure_ascii=False)}")

    print(f"PASS: {task}, случаев {len(spec['cases'])}")


main()
