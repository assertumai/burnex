---
title: Runs and the web UI
description: Run log, status, spend, interrupted runs, resume and the burnex up web UI.
---

Every pipeline launch is a **run** with its own directory in `~/.burnex/runs/<project>/<time>-<id>/`. Everything goes there: the lock of the expanded pipeline, the state, the events, and for every attempt of every step — the prompt, the assembled context, the output, the structured result, check verdicts and spend.

A run is addressed by its short id (`3f9a1c`, printed on the first line of `burnex run`), the full directory name, or `latest`. Commands find runs by the launch directory, so run them from the project root.

## Commands

| Command | What it shows or does |
|---|---|
| `burnex runs [--limit N] [--json]` | recent runs of this project: status, start, duration, cost |
| `burnex status [<id>] [--json]` | run outcome by job, failure reason, pending decisions, the resume command |
| `burnex logs <id> [<job>/<step>] [--follow]` | the event stream, or one step's output |
| `burnex usage <id>` | tokens and money by job, step and attempt |
| `burnex diff <a> <b>` | how two runs differ |
| `burnex decide <id> [<outcome>]` | answer a waiting `decision` step |
| `burnex resume <id> [--from <job/step>]` | a new run that reuses the old run's successful steps |
| `burnex apply <id>` | apply a run's result from a separate tree onto the current one |
| `burnex gc [--older-than 30d]` | without flags only reports; with `--older-than` removes old run files |

## Resume

`burnex resume` creates a new run: steps whose inputs haven't changed and that passed are taken from the old run; everything else runs again. A step's inputs are its key: prompt, context, model, the files it reads. Edit the third job's prompt and the first two won't re-run. Steps in a shared session resume as a whole job. `burnex resume <id> --dry-run` prints the plan — what is reused and why the rest isn't — without running anything.

## Interrupted runs

A run's process can die without writing an outcome: a closed terminal, `kill -9`, a reboot. Such a run doesn't hang in `running` forever — the first reader that sees its process is gone (`burnex status`, `burnex runs`, `resume`, `gc`, the web UI) records it as **interrupted**: status `failed` with an `interrupted_at` mark, shown as `оборван` in the terminal and `Interrupted` in the web UI, with the resume command next to it. `gc` and `resume` refuse to touch a run whose process is still alive. Details in [When a run goes wrong](/burnex/en/guides/troubleshooting/).

A run in which every job was skipped by its conditions still ends `success`, but it isn't presented as one: `burnex run` and `burnex status` add "nothing ran: every job was skipped by its conditions", and `burnex runs` shows it as "all skipped" — a pipeline that did nothing doesn't look green.

## Web UI

```bash
burnex up      # start
burnex down    # stop
```

A single local daemon watches runs across all projects and shows them live. Home answers "what needs me, what is running, what failed, what it costs"; Runs is the list with filters; the run page shows the header with budget meters, a failure banner with Resume, the job graph or timeline, each step's output, agent transcript and context, and the decision card when the run waits. The daemon also fires [schedules](/burnex/en/guides/schedules/). A tour is in [Working in the web UI](/burnex/en/guides/web-ui/).

## Explainability

- `burnex doctor` — Node, git, configuration, agent CLIs and the daemon, in one screen.
- `burnex config` — the effective configuration with the source of each value.
- `burnex config --pipeline <file>` — who will execute each step: backend, model, effort and where they came from.
- `burnex context` — what a step will see, before the run.
- `burnex lint` — structure, references, budgets, before the first token.

## In the Reference

[Run](/burnex/en/reference/run-layout/): [run tree](/burnex/en/reference/run-layout/#дерево-прогона), [run owner and terminal outcome](/burnex/en/reference/run-layout/#владелец-прогона-и-терминальный-исход), [resume](/burnex/en/reference/run-layout/#возобновление), [spend](/burnex/en/reference/run-layout/#расход), [web UI](/burnex/en/reference/run-layout/#витрина), [CLI](/burnex/en/reference/run-layout/#cli).
