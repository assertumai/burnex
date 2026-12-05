---
title: Review gates with evidence
description: A decision step that shows screenshots, documents, a live preview and the diff — and takes feedback back into the pipeline.
---

A `decision` step stops the run until a human picks an outcome. A gate is only as good as what the human sees, so the step declares its evidence with `show`, and a job service can keep a live preview running while they decide.

## A gate with evidence and a live preview

```yaml
version: 1
kind: pipeline
name: review-gate
budget: { wallclock: 1h }

jobs:
  build:
    steps:
      - id: make
        run: [npm, run, build]
        timeout: 10m
        expect: [{ exit_code: 0 }]

  accept:
    needs: [build]
    output: { from: ask }                    # outcome and reason for jobs below
    services:
      preview:
        run: [npm, run, preview, --, --port, "${service.port}"]
        port: auto
        ready: { http: "${service.url}/", timeout: 60s }
    steps:
      - id: ask
        decision:
          prompt: "Open ${services.preview.url} — ship this build?"
          outcomes:
            ship: continue
            again: { effect: continue, label: Needs changes }
            stop: { effect: reject, label: Reject }
          deadline: 24h
          on_expire: stop
          show:
            - image: shots/*.png              # a glob in the job's working tree
              title: Screenshots
            - file: dist/index.html           # a single-file HTML build: live preview
            - link: ${services.preview.url}   # the running preview, opens in a new tab
              title: Open the live preview
            - diff: true                      # files changed relative to HEAD
```

- **Evidence is a snapshot.** When the wait opens, globs are expanded and files are **copied** into the run directory. The human approves what they saw, even if something rewrites the file later, and the copy stays in the run's history. What's missing is named — "not found", "too large", "unavailable" — instead of failing the step.
- **HTML is shown as one file.** The web UI renders an HTML file in a sandboxed frame with Phone (390×844), Tablet (820×1180) and Desktop sizes; relative links to scripts and images next to it don't resolve. For a multi-file build, serve it as a job service and show a `link`, as above.
- **The service lives while the run waits.** A job standing on a `decision` keeps its services up; they stop when the job ends, whatever the outcome. The preview's output is in `burnex logs <run> accept/services/preview`.

## Answering

In the terminal:

```bash
burnex decide <run> --show                                  # question, outcomes, deadline, evidence
burnex decide <run> again --reason "the start button is too small on a phone"
burnex decide <run> ship
burnex decide <run> stop --reason "wrong direction"         # a reject needs a reason
```

`--show` prints the evidence as paths of the copies in the run directory, so you can open them straight from the terminal. In the web UI the same card appears on the run page, next to the waiting step, and on the Decisions screen: images as a gallery (arrow keys to page, `Esc` to close), the HTML preview with a size switch, documents rendered in place, the diff collapsed. You pick an outcome first and then send it; the comment field is there for every outcome.

To be told when a gate opens, add a [`notify` hook](/burnex/en/guides/schedules/#notifications) for `decision_waiting`.

## Feedback that goes back into the work

An outcome with effect `continue` doesn't have to mean "accepted". With the gate inside a `loops` group, "Needs changes" plus a comment sends the work back with the human's own words:

```yaml
loops:
  rounds:
    jobs: [accept, polish]
    while: "jobs.accept.output.outcome == 'again'"
    max_iterations: 5
```

and the fixing job reads `${jobs.accept.output.reason}` in its prompt, runs only `if: "jobs.accept.output.outcome == 'again'"`, and the next pass asks the human again about the improved build. From the second round on, the card shows what was answered before. The complete pattern, including why the final job must list both `accept` and `polish` in `needs`, is in [Human decisions](/burnex/en/reference/decisions/#петля-обратной-связи-с-человеком).

## Deadlines

`deadline` counts from the moment the wait opens; when it passes, the engine applies `on_expire` and records the author as `deadline`, not `user`. `on_expire` can't be a `restart` — a run that restarts itself with nobody watching would loop forever. Time spent waiting for a human is not counted in `wallclock`.

## In the Reference

[Human decisions](/burnex/en/reference/decisions/): [evidence](/burnex/en/reference/decisions/#материалы-для-решения), [the Decisions screen](/burnex/en/reference/decisions/#экран-решения); [services](/burnex/en/reference/pipeline-format/#сервисы-services). A runnable example without any agent: [examples/preview](https://github.com/assertumai/burnex/tree/main/examples/preview).
