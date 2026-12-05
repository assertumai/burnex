---
title: Fan-out with matrix
description: One job declared once, run once per language, size or variant — in parallel, each instance with its own log line and resume point.
---

When the same work has to happen for every language, screen size or variant, declare the job once with `matrix`. The engine multiplies it into ordinary jobs before the run starts, so everything that works for a job — `needs`, `if`, budgets, `burnex status`, `burnex resume --from` — works for each instance.

## A translation per language

```yaml
version: 1
kind: pipeline
name: localize
inputs:
  langs: { type: string, default: "en,ru,de" }
  base: { type: string, default: en }
budget: { cost: $6, wallclock: 1h }
workspace: { mode: worktree }
concurrency: 3

jobs:
  translate:
    matrix:
      lang: ${inputs.langs}                        # "en,ru,de" → translate-en, translate-ru, translate-de
    if: "'${matrix.lang}' != '${inputs.base}'"     # the base language needs no translation
    workspace: { tree: own }                       # own tree per instance → in parallel
    budget: { cost: $1 }
    steps:
      - id: tr
        agent: claude
        prompt: Translate locales/${inputs.base}.json into locales/${matrix.lang}.json.
        permissions: { mode: acceptEdits }
        timeout: 15m
        expect:
          - file_exists: locales/${matrix.lang}.json
          - changed_only: ["locales/${matrix.lang}.json"]

  check:
    matrix: { lang: [ru, de] }
    needs: ["translate-${matrix.lang}"]            # pairwise: check-ru waits only for translate-ru
    workspace: { tree: own }                       # seeded from its one dependency: sees that translation
    steps:
      - id: keys
        run: [node, scripts/check-keys.mjs, "${matrix.lang}"]
        timeout: 1m

  report:
    needs: [check]                                 # all instances of check
    workspace: { mode: cwd }                       # only reports: needs no tree's files
    steps:
      - id: done
        run: [echo, all languages checked]
        timeout: 1m
```

`burnex run --input langs=en,ru,de,fr` changes the set of instances; `burnex lint --input …` and `burnex run --dry-run` show it before anything runs. With `langs=en,fr` lint already fails: `check-ru` names a `translate-ru` that no longer exists.

## The rules

- **Axes.** `matrix` is a map of axes; an axis is a list or a comma-separated string. Several axes give the cartesian product: `{ lang: [en, ru], size: [375, 768] }` is four instances, `build-en-375` … `build-ru-768`. There is no `include`/`exclude` — skip a combination with the instance's own `if`.
- **Values are slugs.** An instance id is the job name plus the values, so a value must be lowercase letters, digits and dashes (`en`, `level-2`, `375`). Keep a short key in the axis and pick the text by it inside the step.
- **Known before the run.** An axis can use inputs, not run-time values: a list produced by a job (`${jobs.*}`, `${steps.*}`) is not multiplied — process it in one step. At most 64 instances per matrix.
- **`${matrix.<axis>}`** is available in the job's wiring (`needs`, `if`, `lane`, `display`), in `with`, and everywhere in an inline job body. In `if` put it inside quotes as a substitution: `if: "'${matrix.lang}' != 'ru'"`. A job file attached with `uses` gets the value as a parameter: `with: { lang: "${matrix.lang}" }`.
- **Referring to the matrix.** `needs: [translate]` and `context_upstream: [translate]` mean all instances. Output, status and data exist only per instance: write `${jobs.translate-ru.output.x}`, not `${jobs.translate.output.x}` — lint lists the instances.

## Parallel or one by one

Instances follow the same tree rules as jobs. Without anything declared they share the job's tree and run **one after another**, each on top of the previous one's edits — `concurrency` doesn't change that, and lint warns about it. To run them in parallel give each its own tree: `workspace: { tree: own }` (as above, in `worktree` or `copy` mode) or `workspace.scope: job` for the whole pipeline. Separate trees are not merged automatically: the next job gets the instances' outputs as usual, and their files only when it folds them into its own tree with a step `merge_trees: { from: [translate] }` (the matrix name means every instance); lint warns about an own tree that dependent jobs need but nobody merges. After the run, `burnex apply` brings the result to your checkout.

## Seeing it

`burnex status` and `burnex runs` list instances as ordinary jobs, in place of the matrix. In the web UI the job graph frames the instances of one matrix together. `burnex resume <run> --from translate-ru` re-runs one instance; `--from translate` re-runs every instance of the matrix.

## In the Reference

[Matrix](/burnex/en/reference/pipeline-format/#матрица-matrix), [expressions](/burnex/en/reference/pipeline-format/#выражения), [trees and scope](/burnex/en/reference/pipeline-format/#область-scope-деревья-и-tree). A runnable example with scripts only: [examples/fanout](https://github.com/assertumai/burnex/tree/main/examples/fanout).
