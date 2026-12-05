---
title: Working in the web UI
description: A tour of burnex up — Home, Runs, the run page, decisions, launching and schedules.
---

`burnex up` starts one local daemon that watches the runs of every project on this machine and prints its address (`http://127.0.0.1:7717` by default). It listens only on `127.0.0.1` and has no login — it is meant for your own machine. `burnex down` stops it; `burnex doctor` tells you whether it is up and which engine build it serves.

The UI has no state of its own: everything it shows comes from the run logs the engine writes, so a run started from the terminal appears there at once, and a decision taken in the terminal closes the card in the browser.

## The shell

The menu on the left groups screens: **Work** (Home, Runs, Pipelines, Schedule), **Review** (Decisions, Proposals), **Agents** (agents and models, review and discussion strategies), **Workspace** (projects, packages, secrets), **Customize** and **System** (usage, cleanup). A count next to Decisions means a run is waiting for you. `⌘K` / `Ctrl K` opens the command palette, `?` lists the shortcuts, `g` followed by a letter jumps to a menu item. The theme follows the system or can be set to light or dark.

## Home

The first screen answers four questions across all projects: what needs you, what is running, what failed recently, and what today cost. Each card leads to the run in question. **New run** opens the launch dialog.

## Runs

Every run across all projects, newest first, with runs that need your input on top. Filter by project, pipeline or status; pick columns (description, result, duration, estimated cost, tokens). The statuses match the terminal: `Running`, `Needs input`, `Succeeded`, `Failed`, `Interrupted` — the last one is a run whose process died without recording an outcome (see [When a run goes wrong](/burnex/en/guides/troubleshooting/)).

## The run page

- **Header** — status, duration, tokens, cost (marked `estimate` when priced from the catalogue), and a meter for each declared budget: spent, cap, share; at 80 % it says `near limit`. The time meter counts engine time only, so it stands still while the run waits for a human. **Run again** reopens the launch dialog with the same pipeline and inputs.
- **Failure banner** — on a stopped run: where it stopped, the engine's reason, the last lines of the failing step's output, and the actions: open the step, copy `burnex resume <run> --from <job>`, or resume from that job right away.
- **Jobs** — as a **Graph** (dependencies; instances of one matrix are framed together) or a **Timeline**. Without a selection the page picks the step that matters — the failed one, else the one waiting for a decision, else the running one — and follows the active step while the run is live. Clicking a job or step stops following and puts the selection in the address, so a link or reload opens the same step.
- **Step output** — the log viewer: line numbers, search with a match counter, wrapping, copy without escape codes, ANSI colours, and **Jump to latest** when you scrolled up. An agent step shows the agent's transcript — messages and tool calls, at Summary, Normal or Everything density — and the context breakdown: which files and outputs went into the prompt and how large each was.
- **Decision card** — when a step waits for a human, the same card as on the Decisions screen sits next to it.

## Decisions

Every waiting run of every project, oldest wait first. A card shows the question, the outcomes and what each will do to the run, how long it has been waiting and what happens at the deadline. Above the outcomes is the evidence the step declared with `show`: images as a gallery, an HTML file as a live preview with Phone, Tablet and Desktop sizes, documents rendered in place, the diff collapsed, links as buttons. Pick an outcome, optionally add a comment — required for a reject — and send. Details in [Review gates with evidence](/burnex/en/guides/review-gates/).

## Launching a run

**New run** (Home, Runs) or **Run…** (a pipeline card, a schedule row) opens the launch dialog on that pipeline: inputs, `env` overrides declared by the pipeline, shadow mode, and the agent for this run. After launch the dialog takes you straight to the new run's page; if `burnex run` refused before creating a run, the reason stays in the dialog.

## Schedule

Pipelines with `triggers.schedule`: whether the trigger service is on, the next and last fire of each entry with a link to the run it started, **Pause** / **Resume** per entry, **Run now**, and the recent decisions of the service. See [Schedules and notifications](/burnex/en/guides/schedules/).

## In the Reference

[Web UI](/burnex/en/reference/run-layout/#витрина) in the run layout, [the Decisions screen](/burnex/en/reference/decisions/#экран-решения), [configuration of the UI](/burnex/en/reference/config/).
