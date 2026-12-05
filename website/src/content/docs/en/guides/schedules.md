---
title: Schedules and notifications
description: Run a pipeline on a cron schedule from the web UI daemon, and get told when a run waits, fails or a schedule is skipped.
---

A maintenance pipeline — dependency bumps, a nightly check, a weekly report — is an ordinary pipeline with a `triggers.schedule` entry. Schedules are fired by the web UI daemon, and `notify` hooks tell you what happened without opening the browser.

## A nightly pipeline

```yaml
version: 1
kind: pipeline
name: nightly-deps
triggers:
  schedule:
    - { cron: "0 3 * * 1-5", timezone: Europe/Berlin }
budget: { cost: $3, wallclock: 40m }
jobs:
  upgrade:
    budget: { cost: $2 }
    until: { max_iterations: 3, check: [{ cmd: npm test }] }
    steps:
      - id: bump
        agent: claude
        prompt: Update dependencies to their latest patch versions and fix whatever breaks.
        permissions: { mode: acceptEdits }
        timeout: 20m
        expect: [{ changed_only: ["package.json", "package-lock.json", "src/**"] }]
```

`cron` is five crontab fields (`*`, numbers, ranges, lists, steps; no month or day names, no `@daily` macros); `timezone` is an IANA zone name, the machine's zone if omitted. `burnex lint` rejects an expression it can't parse, an unknown zone and a schedule that can never fire (`0 0 30 2 *`), and reminds you with a warning that the schedule needs the daemon.

## Turning it on

```bash
burnex up                            # the daemon fires schedules while it runs
burnex schedule enable               # the trigger service is off by default
burnex schedule                      # entries: next and last fire, paused or active
burnex schedule pause nightly#0      # skip this entry's moments until resumed
burnex schedule resume nightly#0
burnex schedule disable
```

An entry is addressed as `<pipeline>#<number>`; the pipeline can be its path, its file name or the name without the extension. `burnex schedule` works without the daemon and says plainly on its first line when nothing will fire. The Schedule screen of the web UI shows the same and has **Pause**/**Resume**, **Run now**, and the recent decisions of the service.

What the service does:

- **Off by default.** Updating burnex never starts spending your subscription on its own. Moments that passed while the service was off are not caught up.
- **One run per moment.** The last considered moment is recorded before the run starts, so restarting the daemon doesn't repeat it.
- **Catch-up after sleep.** If the daemon was down or the machine slept, at most one missed moment — the latest — runs, and only within `ui.triggers.max_catchup_hours` (2 hours by default, home config only). Older moments are skipped as `missed`.
- **No overlap.** If a run of the same pipeline is still going, the moment is skipped as `overlap`. If the last run hit the subscription's rate-limit window and it hasn't reset, the moment is skipped as `reset_window`.
- **Keep the Mac awake.** `ui.triggers.keep_awake: true` (macOS, home config) holds `caffeinate` for the duration of a scheduled run. A closed lid still sleeps the machine.

A machine that doesn't keep the daemon up can call the same pipeline from cron or launchd: `burnex run <pipeline> --scheduled <ISO 8601 moment> --schedule-entry <number>`.

## Notifications

`notify` in `~/.burnex/config.yml` (or the project's `.burnex/config.yml`) sends events to a shell command, a webhook, or both:

```yaml
# ~/.burnex/config.yml — a macOS notification
notify:
  command: >-
    osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title "burnex"' -e 'end run' "$BURNEX_NOTIFY_MESSAGE"
  events: [decision_waiting, run_failed, schedule_skipped]
```

| Event | When |
|---|---|
| `decision_waiting` | a `decision` step waits for a human |
| `budget_exceeded` | a spend cap was hit (once per run) |
| `run_failed` | a run ended in failure |
| `run_finished` | a run ended otherwise: success, cancellation |
| `schedule_skipped` | a scheduled moment was skipped (`overlap`, `reset_window`, `missed`) or failed to start; a pause sends nothing |

The command gets the event as JSON on stdin plus `BURNEX_NOTIFY_EVENT`, `BURNEX_NOTIFY_MESSAGE` and `BURNEX_NOTIFY_URL` (a link to the run in the web UI); `webhook` POSTs the same JSON. Delivery never changes a run's outcome: a failed delivery goes to `~/.burnex/notify.log` and a short warning. A run killed without writing its end (`kill -9`, power loss) can't report it.

## In the Reference

[Schedule](/burnex/en/reference/pipeline-format/#расписание-triggersschedule), [`burnex schedule`](/burnex/en/reference/run-layout/#расписания-burnex-schedule), [notifications](/burnex/en/reference/config/#уведомления-notify).
