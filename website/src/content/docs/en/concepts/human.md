---
title: Human decisions
description: The decision step — a declared point where the run waits for a human.
---

In burnex, a human isn't "an operator watching the agent" but the executor of a declared step. A `decision` step pauses the run and waits for a human to pick one of the named outcomes.

```yaml
- id: gate
  decision:
    prompt: Apply the plan to the working tree?
    outcomes:
      approve: continue
      deny: { effect: reject, label: Reject }
      redo: { effect: restart, label: Check again }
    deadline: 1h
    on_expire: deny
```

## Outcomes

There are exactly three effects, and the set is closed:

| Effect | What happens |
|---|---|
| `continue` | the step succeeds and the run moves on |
| `reject` | the run stops with the reason "rejected — `<reason>`"; a reason is required |
| `restart` | the run stops and resumes from the specified step |

`deadline` is the time limit from when waiting starts; `on_expire` is the outcome once it passes (not `restart`: a run that restarts itself without a human would loop forever). The step's output — `outcome`, `effect`, `by`, `reason` — is available to jobs further down the graph.

## What the human sees

No need to decide blind: `show` puts what is being approved above the outcomes — screenshots, a document, a live HTML build, a link, a summary of what changed in the tree.

```yaml
    show:
      - image: shots/*.png
      - file: design/concept.md
      - link: ${jobs.preview.output.url}
        title: Open the build
      - diff: true
```

Evidence is copied when the wait opens; a missing file is listed as "not found" instead of failing the step. In the web UI images open as a gallery, an HTML file is a live preview with Phone, Tablet and Desktop sizes, a document is rendered in place, the diff is collapsed, and a link — for example a [job service](/burnex/en/reference/pipeline-format/#сервисы-services) that stays up while the run waits — opens in a new tab. More in [Review gates with evidence](/burnex/en/guides/review-gates/).

## Picking one of several

When agents upstream produced several candidates — three game concepts, two visual directions — `choices` lets the human pick the one the run continues with. It is a static list or a reference to a list from an upstream job:

```yaml
- id: ask
  decision:
    prompt: Which concept do we build?
    choices: ${jobs.ideas.output.concepts}   # [{ id, label?, description? }] or strings
    outcomes:
      build: continue
      stop: { effect: reject }
```

The offered list is recorded when the wait opens. A `continue` outcome is accepted only together with one of the offered ids, and downstream jobs read the pick as `${jobs.pick.output.choice}` and the whole item as `${jobs.pick.output.choice_item.*}`. In the web UI the options are a compact list above the outcomes.

## How to respond

```bash
burnex decide <run> --show                   # question, outcomes, deadline and evidence
burnex decide <run> approve --reason "ok"    # a comment goes with any outcome
burnex decide <run> deny --reason "too early"
burnex decide <run> redo --from check/inspect
burnex decide <run> build --choice moss       # pick an option for a continue outcome
```

or with the same card in the web UI (`burnex up`): on the run page, next to the waiting step, and on the Decisions screen, which lists every waiting run. A comment can go with any outcome; it reaches downstream jobs as `output.reason`, which is how a human sends "what to change" back into a loop. From the second round on, the card shows what was answered before. The wait shows up in `burnex status`, survives a restart of the web UI daemon, and the run status stays `running`.

## Where to place it

Before anything irreversible: merging into main, publishing, applying a plan to a live environment. Anything a code check can decide is better decided by a check — a human is needed where a choice is needed.

## In the Reference

[Human decisions](/burnex/en/reference/decisions/) — fields, deadline, waiting in the run log, restart as resume. Example: [examples/decision](https://github.com/assertumai/burnex/tree/main/examples/decision).
