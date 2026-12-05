---
title: From a prompt to a web product
description: The web-product template — concept, design discussion, build, translation, browser QA and acceptance on a live preview, from one line.
---

The `web-product` template turns one line — "a match-three game with cats", "a coffee shop landing page", "a times-table trainer" — into a finished static build: a concept, a design agreed by several agents, a content plan, the implementation, translations, several rounds of QA in a real browser, acceptance by a human, and an archive with a report. The template knows nothing about the genre: a game, a landing page and a tool go through the same stages; only the prompt differs.

## Run it

```bash
burnex init --template web-product
git add -A && git commit -m "burnex: web-product"
npm i -D playwright && npx playwright install chromium     # or --input skip_browser=true
burnex run .burnex/pipelines/web-product.yml \
  --input prompt="a match-three game with cats" --input langs=en,ru
```

The commit is required: the run works in an isolated tree (`workspace: worktree`) built from `HEAD`, and the template's scripts under `.burnex/web-product/scripts/` must be in it. The result comes back into your checkout with `burnex apply <run>`.

## Inputs

| Input | Default | Meaning |
|---|---|---|
| `prompt` | — (required) | what to build, in a line or a paragraph |
| `langs` | `en` | comma-separated languages; each one except the base is a `localize` matrix instance |
| `base_lang` | `en` | the language strings are written in; the others are translated from it |
| `out` | `product` | the build directory in the repository |
| `qa_rounds` | `3` | how many "check → review → fix" rounds are allowed |
| `autopilot` | `false` | `true` — no gates: the concept and acceptance don't wait for a human |
| `skip_browser` | `false` | `true` — no browser check (no Playwright, CI without a browser) |

## Stages

1. **concept** — a deep-tier agent, read-only, turns the prompt into a brief by schema: title, slug, audience, core loop, screens, success criteria, risks.
2. **concept gate** — you read the brief: `approve`, `redo` with a comment (up to three rounds), or `reject`.
3. **design** — a `discuss` step: three participants propose approaches, an author drafts the decision points, participants object, an aggregator writes the design document.
4. **content** — the content plan and every UI string, written to `<out>/data/content.json` and the base locale.
5. **implement** — the build in `<out>/`; after every attempt the engine runs `web-static-check` and feeds the failures back, up to four attempts.
6. **localize** — a [matrix](/burnex/en/guides/matrix/) over `langs`: one fast-tier instance per language, each allowed to edit only its own locale file.
7. **i18n** — `i18n-parity`: every language has the same keys and placeholders as the base one.
8. **qa** — up to `qa_rounds` rounds: a preview service comes up, `web-static-check`, `i18n-parity` and `browser-check` run (phone, phone landscape, tablet, desktop × every language, a screenshot of each), then independent reviewers with fresh context, then a fix that receives the findings as files. The loop ends when no fix was needed.
9. **acceptance** — a [gate with evidence](/burnex/en/guides/review-gates/): screenshots, a link to the live preview (the service keeps running while you decide), the QA summary and the diff. `ship`, `again` with a comment — a polish job applies it, re-runs the checks and asks again (up to five rounds) — or `reject`.
10. **package** — an agent writes `REPORT.md`; a script stores `<slug>.tar.gz` and the report as run artifacts.
11. **triage** — only on failure: explains what broke and which command continues. Outside the run budget, with its own small cap.

## Gates

```bash
burnex decide <run> --show                                   # what the gate asks and its evidence
burnex decide <run> redo --reason "more cats, less text"
burnex decide <run> approve
burnex decide <run> again --reason "the Play button is too small on a phone"
burnex decide <run> ship
burnex apply <run>                                           # take the build into your checkout
```

The same on the run page in `burnex up`: screenshots, the preview link and the summary sit right next to the outcome buttons. Every comment is saved to `design/feedback.md` with its round number, so the next round's agent reads the whole history, not only the last sentence.

## Budgets and model tiers

The whole run is capped at `$60` and `4h` of working time (waiting for a human doesn't count). Expensive decisions — the brief and the review summary — run on the `deep` tier; the main work on `balance`; translation, the report and triage on `fast`. Every loop has its own money cap, every `until` job its own budget. Tiers resolve to concrete models through the backend configuration, so the template works the same on Claude, Codex, Cursor and Copilot.

## Adjusting it

- Other screen sizes — the `viewports` parameter of `browser-check` in the `qa-check` and `polish` jobs.
- A click-through scenario — the `smoke` parameter: `[{ tap: "#play" }, { visible: ".board" }]`.
- Different reviewers or discussion participants — the strategy files in `.burnex/`.
- Nobody to ask — `--input autopilot=true`; for an unattended night run give the gates a `deadline` and `on_expire`.

## In the Reference

The full description of the template, in Russian: [docs/web-product.md](https://github.com/assertumai/burnex/blob/main/docs/web-product.md). Related: [services](/burnex/en/reference/pipeline-format/#сервисы-services), [matrix](/burnex/en/reference/pipeline-format/#матрица-matrix), [human decisions](/burnex/en/reference/decisions/).
