---
title: Retries and budgets
description: attempts, until, and budgets — how many times and at what cost burnex retries work.
---

Agents make mistakes, so retries are a normal part of a pipeline. But every retry is bounded: by the number of attempts and by a budget. The worst case is computed up front.

## attempts — retry a step

```yaml
- id: implement
  agent: claude
  attempts:
    max: 3
    escalation:
      - include_failure: true              # attempt 2 sees why attempt 1 failed
      - include_failure: true
        model: opus                        # attempt 3 uses a stronger model
```

Each attempt is logged separately, with its own spend. A step that reliably passes only on the third try points to a problem in the prompt or spec, and `burnex usage` will show it.

## until — retry a job until a check passes

```yaml
jobs:
  fix:
    until: { max_iterations: 4, check: [{ cmd: npm test }] }
    steps:
      - id: repair
        agent: claude
        prompt: Fix the failing tests.
```

All steps → check → if it fails and limits remain, a new iteration. The failed check's output is fed to the steps of the next iteration. Running out of iterations fails the job with reason `until_not_met`.

To repeat a **group** of jobs (check → fix), use `loops`; to roll back and retry a whole job, use `attempts` on the job.

## Budget

```yaml
budget:
  tokens: 2M
  cost: 20              # dollars
  wallclock: 2h
  rate_limit_pct: 80    # don't use more than 80% of the subscription rate-limit window
  on_exceed: wait       # wait | stop
```

There are three levels — pipeline, job, step; whichever cap is hit first applies. Spend is tracked continuously from the backend's stream: exceeding it aborts the current step without waiting for it to finish. Before each step the cap is checked, and a step that no longer fits isn't started at all.

`burnex lint` warns about a loop without a budget and prints the worst case: `Σ (step budget × attempts) × max_iterations × job attempts`.

## When the backend fails

Not every failure is the agent's fault. The engine sorts a backend refusal into a class, and each class has its own outcome:

| Class | What it is | What the run does |
|---|---|---|
| `rate_limit` | the subscription's rate-limit window is used up | waits for the reset with `on_exceed: wait`, otherwise stops |
| `transient` | server overload or 5xx, a dropped connection, DNS | retries the step after 5, 10, 20, 40, 80 seconds; after five pauses — fails with exit code 4 |
| `unauthenticated` | the CLI isn't signed in | stops at once, exit code 4 |
| `context_overflow`, `invalid_request` | the request can't succeed as sent | stops at once: the same input would fail the same way |

A retry after a transient failure doesn't use up `attempts.max`; the pause counts toward `wallclock` and is written to the run log as a `backend.waiting` event.

## Silence

A step that prints nothing for longer than `defaults.stall_timeout` gets a `step.stalled` event. By default that's all (`stall_action: notify`); with `defaults.stall_action: kill` in the configuration, a silent agent call is stopped and its attempt fails, so `attempts` can retry it. Command steps are never killed for silence — a quiet build is normal. A hung CLI spends nothing, so only a `timeout` on the step bounds it for sure.

## In the Reference

[backend failures](/burnex/en/reference/pipeline-format/#порядок-и-отказы), [timeouts](/burnex/en/reference/pipeline-format/#таймауты), [attempts](/burnex/en/reference/pipeline-format/#attempts), [until](/burnex/en/reference/pipeline-format/#until), [loops](/burnex/en/reference/pipeline-format/#loops), [budget](/burnex/en/reference/pipeline-format/#бюджет), [run spend](/burnex/en/reference/run-layout/#расход).
