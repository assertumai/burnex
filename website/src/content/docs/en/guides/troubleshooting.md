---
title: When a run goes wrong
description: doctor, lint, status, logs, interrupted runs, resume and gc — finding the cause and continuing without starting over.
---

A failed run in burnex is a record, not a loss: every attempt of every step is in the run log, and `burnex resume` continues from where it broke, reusing everything that already passed. The order below goes from the cheapest check to the most specific one.

## Before the run

```bash
burnex doctor                          # Node, git, configuration, agent CLIs, the daemon
burnex lint burnex.yml --input k=v     # structure, references, budgets — nothing runs
burnex run burnex.yml --dry-run        # expand the whole run, start nothing
```

`doctor` exits with code `2` only when a hard requirement fails (an unsupported Node, a configuration that doesn't parse, a runs directory you can't write). A missing agent CLI is a warning for a connected backend and information for one that isn't connected — the line tells you which `plugins:` entry connects it.

`lint` reports every problem in one pass as `file:line:column` with a hint and, for typos, a "did you mean". Pass the same `--input` values as to `run`: many checks depend on them.

## The run failed

A failed `burnex run` ends with the failing `job/step`, the last lines of its output, and two ready commands — one to read the full output, one to continue. Later, from the project root:

```bash
burnex status                          # every job, the failing step and reason, the resume command
burnex logs <run> <job>/<step>         # that step's stdout and stderr
burnex logs <run>                      # the full event stream
burnex usage <run>                     # tokens, cost and time per step and attempt
```

`<run>` is the short id from the first line of the run, or `latest`. Each step directory under `~/.burnex/runs/…` keeps the evidence: `prompt.txt` (what the agent was told), `context.json` (what was attached), `stdout.log`, `expect.json` (which check rejected it) and `diff.patch` (what it changed).

Find the cause before changing anything. A check that fails on every attempt is information about the prompt, the context, or the permissions; weakening the check only hides it.

| Exit code | Meaning |
|---|---|
| `0` | success |
| `1` | a job failed |
| `2` | configuration or lint error, unknown flag |
| `3` | stopped by budget |
| `4` | backend unavailable: not signed in, CLI not found, or a transient failure that outlived its retries |
| `130` | canceled |

## Continue instead of starting over

```bash
burnex resume <run> --dry-run          # what will be reused, what re-runs, and why
burnex resume <run>                    # a new run that reuses every unchanged successful step
burnex resume <run> --from build/check # force re-running from a job or step
burnex resume <run> --set topic=cache  # change an input; everything that depends on it re-runs
```

Fix the prompt or the code first, then resume: steps whose inputs didn't change are taken from the old run, so you pay only for what has to run again. `burnex status --explain` shows, step by step, whether it would be reused.

## The run was interrupted

If the process running a pipeline dies without writing an outcome — the terminal closed, `kill -9`, the machine rebooted — the run is not left `running` forever. The first command that looks at it records it as interrupted:

```text
$ burnex runs
прогон  пайплайн  состояние  начат             длительность  цена
e454d3  preview   оборван    2026-12-05 01:50  5s            $0.0000
326a56  preview   успех      2026-12-05 01:49  46s           $0.0000
продолжить оборванный e454d3: burnex resume e454d3 --from preview
```

`оборван` ("interrupted") is a `failed` run with an `interrupted_at` mark; `burnex status` names the jobs that were cut off, and the web UI labels the run `Interrupted` with a Resume button. Background processes a killed run had started — job services, a step's child processes — may outlive it; stop them yourself.

`resume` and `gc` refuse to touch a run whose process is still alive, so a second terminal can't break a run in progress.

## The run seems stuck

`burnex status` says what the run is waiting for:

- **A human decision** — `ждёт решения: <job/step>`. `burnex decide <run> --show` prints the question, outcomes and evidence; `burnex decide <run> <outcome>` answers. The same card is on the run page.
- **A rate-limit window** — with `on_exceed: wait` the run sleeps until the window resets; status shows when it wakes up.
- **A backend outage** — transient failures are retried after growing pauses (5 to 80 seconds), written to the log as `backend.waiting`.
- **A silent agent** — a step that prints nothing for `stall_timeout` gets a `step.stalled` event; with `defaults.stall_action: kill` the silent agent call is stopped and retried. Only a `timeout` on the step bounds a hung CLI for sure.

## Nothing ran

A run where every job was skipped by its conditions ends `success`, but `burnex run` and `burnex status` add "nothing ran: every job was skipped by its conditions", and `burnex runs` shows it as "all skipped". Check the `if`, `on` and inputs; `burnex lint` warns when a false `if` would skip everything below it.

## Cleaning up

```bash
burnex gc                              # report only: what takes space
burnex gc --older-than 30d             # remove run files older than 30 days
```

Removing a run keeps its manifest, state and usage, so it still appears in lists and spend reports. `gc --stats` prunes the spend store instead.

## In the Reference

[Run owner and terminal outcome](/burnex/en/reference/run-layout/#владелец-прогона-и-терминальный-исход), [resume](/burnex/en/reference/run-layout/#возобновление), [cleanup](/burnex/en/reference/run-layout/#уборка), [burnex doctor](/burnex/en/reference/run-layout/#диагностика-окружения-burnex-doctor), [logs and events](/burnex/en/reference/run-layout/#логи-и-события).
