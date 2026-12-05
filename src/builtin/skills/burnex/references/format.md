# Pipeline document reference

Field-level reference for `kind: pipeline` and `kind: job` documents. Unknown
keys are rejected at parse time, so anything not listed here is probably a typo
or a plugin contribution — confirm with `burnex schema` and
`.burnex/schema/*.json`.

## Contents

- [Files and path resolution](#files-and-path-resolution)
- [Pipeline top level](#pipeline-top-level)
- [Job body](#job-body)
- [Job wiring](#job-wiring-keys-on-the-jobsid-entry): [matrix](#matrix)
- [Job services](#job-services)
- [Steps](#steps): [agent](#agent-step), [run](#run-step), [script](#script-step), [uses](#reusable-step-uses), [merge_trees](#merge_trees-step), [review / discuss / decision](#review-discuss-decision)
- [expect predicates](#expect-predicates)
- [attempts, until, loops](#attempts-until-loops)
- [Passing values between jobs](#passing-values-between-jobs)
- [Substitutions and expressions](#substitutions-and-expressions)
- [Workspace](#workspace)
- [Sessions](#sessions)
- [Context](#context)
- [Budget](#budget)
- [Environment and secrets](#environment-and-secrets)
- [Agent, model, tier, effort](#agent-model-tier-effort)

## Files and path resolution

| File | Role |
|---|---|
| `burnex.yml` | default pipeline of the project |
| `.burnex/pipelines/<name>.yml` | named pipelines |
| `.burnex/jobs/<name>.yml` | reusable jobs (`kind: job`) |
| `.burnex/steps/<name>/step.yml` | reusable steps (`kind: step`) |
| `.burnex/scripts/` | files for `script:` steps and predicates |
| `.burnex/prompts/`, `.burnex/schemas/` | conventional homes for prompts and JSON Schemas |
| `.burnex/review-strategies/`, `.burnex/discussion-strategies/` | multi-agent strategies |
| `.burnex/config.yml` | project configuration |

Three different path rules — mixing them up is the most common authoring error:

- `uses:` of a job, `prompt: file:…`, `schema:` / `output_schema:`, and
  `review:` / `discuss:` with a `./` path resolve **from the file that declares
  them**. A job in `.burnex/jobs/` therefore writes `../prompts/x.md`.
- `context:` paths, paths inside `run:`, and `file_exists` resolve **from the
  job's working directory** (the workspace root).
- `script: name.py` and step-level `uses: name` are **names looked up in
  layers**: project `.burnex/scripts|steps/` → `~/.burnex/…` → built-in. A
  `script:` value starting with `./` or `../` is instead a path from the
  declaring file.

`schema: burnex:<name>` refers to a schema shipped with the engine (for example
`burnex:design-doc`). `burnex run burnex:<name>` runs a pipeline shipped with
the engine, `burnex run <package>:<name>` one from a user package.

## Pipeline top level

```yaml
version: 1
kind: pipeline
name: implement-change

inputs:                       # CLI: --input change=foo; list them: burnex run <file> --inputs
  change: { type: string, required: true, description: OpenSpec change name }
  brief: { type: text, required: true, example: "A cozy puzzle game" }  # multi-line; CLI: --input brief=@brief.md
  lang: { type: string, enum: [en, ru], default: en }   # enum only on string
  passes: { type: int, min: 1, max: 5, default: 2 }     # min/max only on int
  skip_review: { type: bool, default: false }
  notes: { type: text }       # optional, no default: expands to "" when not passed; `if: inputs.notes` is false
  # optional bool without default is false; give an optional int a default — it stays undefined otherwise

workspace: { mode: cwd }      # cwd | worktree | copy — see Workspace
env: { NODE_ENV: test }
env_files: [.env.test]
env_deny: ["AWS_*"]
secrets: { ... }              # see Environment and secrets
context: [AGENTS.md]          # inherited by every agent step
project:                      # overrides project.* of the configuration
  check: npm run check
  tools: [npm, npx, node]
  edit_paths: [src/**, test/**]
defaults: { agent: claude, session: shared }
agent: claude                 # agent/model/model_tier/effort also allowed at the root
mcp: { ... }                  # MCP servers for agent steps
shell: [bash, -lc]            # prefix for string-form run
skip_exit_code: 78            # see run step
budget: { tokens: 2M, cost: 20, wallclock: 2h, rate_limit_pct: 80, on_exceed: stop }
concurrency: 1                # parallel jobs; default 1
fail_fast: true               # default true
triggers: { schedule: [{ cron: '0 4 * * *', timezone: Europe/Berlin }] }
jobs: { ... }
loops: { ... }                # see attempts, until, loops
```

Inputs (`inputs`, and the same keys in a job's `params`): `type` is `string`,
`text` (multi-line string), `bool` or `int`. Give every input a one-line
`description` and, where useful, an `example`: the web launch form shows them
as help and placeholder, and `burnex run` prints them in its inputs table.
`enum` (strings only) and `min`/`max` (ints only) are validated at launch; a
`default` must satisfy them or lint fails. A missing or invalid input makes
`burnex run` list every problem at once, the inputs table and a ready command.
`--input name=@file` reads a `text` input from a file (`@@` = literal `@`).

`triggers.schedule` fires only while the dashboard daemon runs (`burnex up`)
and its trigger service is on (`burnex schedule enable`; off by default).
One run per moment; a moment missed while the machine slept is caught up once
within `ui.triggers.max_catchup_hours` (default 2); a moment is skipped while a
run of the same pipeline is alive. `burnex schedule` lists next/last fires and
pauses an entry (`burnex schedule pause <pipeline>#<N>`). Without the daemon,
an external scheduler can call
`burnex run … --scheduled <ISO moment> --schedule-entry <N>`.

## Job body

A job is written inline under `jobs.<id>` or in its own file and attached with
`uses:`. These keys belong to the job body (both forms):

```yaml
version: 1                    # only in a separate file
kind: job
name: implement
description: Implement the plan until the build is green

params:                       # filled by `with:` at the attach site
  change: { type: string, required: true }
  max_iterations: { type: int, default: 4 }

session: shared               # shared | per_step
context: [ ... ]
context_upstream: all         # all | none | [job ids]
output: { from: write-code, schema: ./schemas/implement.json }
outputs: [sha]                # keys the job must publish to $BURNEX_JOB_OUTPUTS
data: [title]                 # keys the job may publish with `burnex data`
inputs: [config/settings.json] # extra files for the step fingerprint
budget: { tokens: 500k, wallclock: 30m }
attempts: { max: 2 }          # retry the whole job on a rolled-back tree
until: { max_iterations: 4, check: [{ cmd: npm test }] }
permissions: { ... }          # default for the job's agent steps
env: { ... }
services: { ... }             # background processes for the job, see Job services
steps: [ ... ]
```

A job file may read `${params.*}`, `${project.*}` and `${job.lane}` but not
`${inputs.*}` — pass pipeline inputs through `with:` so the job stays reusable.

Job statuses: `success | failed | skipped | canceled | budget_exceeded`.

## Job services

`services:` in the job body starts background processes (a dev or preview
server, a test database) in the job's working tree before its first step,
waits until each is ready, and stops them when the job ends for any reason.

```yaml
jobs:
  e2e:
    services:
      web:
        run: [npm, run, preview, --, --port, "${service.port}"]   # argv list or a shell string
        port: auto                       # or a number; without port there is no url
        ready:                           # exactly one probe
          http: "${service.url}/"        # 2xx-4xx answer (or /health with port); or tcp: <port>|<host>:<port>|[::1]:<port>, log: <regex>, delay: 2s
          timeout: 60s                   # default 60s
        env: { NODE_ENV: production }
        cwd: app                         # relative to the job's tree
        optional: false                  # true: the service exiting does not fail the job
    steps:
      - id: test
        run: [npx, playwright, test]
        env: { BASE_URL: "${services.web.url}" }
      - id: look
        decision:
          prompt: "Open ${services.web.url} and decide"
          outcomes: { ship: continue, stop: { effect: reject } }
```

- `${services.<name>.url|port|host}` anywhere in the job; `${service.*}` inside
  the service's own declaration. Every step also gets
  `BURNEX_SERVICE_<NAME>_URL` and `BURNEX_SERVICE_<NAME>_PORT` (`api-v2` →
  `BURNEX_SERVICE_API_V2_URL`).
- A service that is not ready in time fails the job before its first step;
  the reason quotes the service's last output lines. A required service that
  exits mid-job interrupts the running step and fails the job with its exit code.
- Services stay up through `attempts`, `until` iterations and a `decision`
  wait (the human opens the preview); a `loops` participant restarts them
  every pass. They are stopped (SIGTERM to the process group, SIGKILL after
  5s) on success, failure, cancel and engine errors. If the runner itself was
  killed, the next `status`/`resume`/`gc` stops the orphaned services.
- A numeric `port` already taken by another process fails the job before the
  service starts (the probe would otherwise answer from the wrong server).
- Logs: `burnex logs <run> <job>/services/<name>`; each log file is capped at
  10 MB (the older part moves to `stdout.log.1`). Changing a service
  invalidates the job's steps on resume.
- Lint rejects references to undeclared services, `url`/`port` of a service
  without `port`, `${service.*}` outside a service, and two services of a job
  on the same port; it warns about services in a `workspace: cwd` job with
  agent steps (files the server writes end up in the agent's diff).

## Job wiring (keys on the `jobs.<id>` entry)

These describe the job's role in *this* pipeline. They are rejected inside a
job file.

| Key | Meaning |
|---|---|
| `uses: ./jobs/x.yml` | attach a job file |
| `with: { k: v }` | values for the job's `params` (string, number or bool) |
| `needs: [a, b]` / `needs: all` | direct dependencies / "after the rest of the graph finished in any outcome" |
| `on: success \| failure \| always` | which dependency outcome triggers the job (default `success`) |
| `if: "<expr>"` | data condition, evaluated when the job becomes ready |
| `lane: a` | bookkeeping label for a parallel lane (`apply --lane`, `merge-lanes`) |
| `session_group: build` | several jobs continue one agent dialog |
| `budget_exempt: true` | keep running after the run budget stopped the graph (only with `on: always\|failure`, needs own `budget` if it calls a model) |
| `display: { title: "${jobs.x.data.title}" }` | label shown in the dashboard |
| `matrix: { lang: [en, ru] }` | expand the job into one instance per value combination at parse time — see [Matrix](#matrix) |
| `workspace`, `env`, `budget`, `context`, `shell`, `skip_exit_code` | override the job body's values |

`on` is about dependency outcomes, `if` is about data; both must hold.
Skipped dependencies do not block `on: success`, but a job whose dependencies
were *all* skipped is skipped too — except with `on: always`. Triage pattern:
`needs: all` + `on: failure`. Summary pattern: `needs: all` + `on: always`.

Skips cascade, and a run where everything below an optional job was skipped
still ends `success`. The one correct spelling for "run after the optional
job, but also without it" is to list a job that always runs next to it:

```yaml
gate:  { needs: [plan], if: "not inputs.skip_gate", steps: [...] }
build: { needs: [plan, gate], steps: [...] }     # not needs: [gate]
```

`plan` is transitive here, yet lint does not call it redundant: the
"transitive dependency listed explicitly" warning fires only when the direct
dependency cannot be skipped. With `needs: [gate]` lint warns that a false
`if` ends the run green with nothing below it executed. If the skip *is*
intended, say so with the same `if` on the first job below.

Jobs without mutual dependencies run in parallel up to `concurrency`. With
`fail_fast: true` the first failure stops new jobs from starting; running ones
finish, then `on: failure` and `needs: all` jobs run.

### Matrix

```yaml
inputs:
  langs: { type: string, default: "en,ru,es" }
workspace: { mode: worktree }        # `tree: own` needs an isolated workspace
jobs:
  translate:
    matrix:
      lang: ${inputs.langs}          # or a list: [en, ru, es]
    workspace: { tree: own }         # own tree per instance -> instances run in parallel
    steps:
      - id: tr
        agent: claude
        prompt: Translate the game strings to ${matrix.lang}.
        output_schema: schemas/strings.json
  package:
    needs: [translate]               # waits for every instance
    steps:
      - id: collect
        merge_trees: { from: [translate] }   # fold the instances' files into this tree
      - id: zip
        run: [./pack.sh]
```

- The job is expanded **at parse time** into plain jobs `translate-en`,
  `translate-ru`, `translate-es` (job name + axis values joined by `-`). Status,
  resume (`--from translate-ru`), `apply --job`, the lock and the dashboard see
  instances as ordinary jobs; the dashboard graph frames them as one group.
  `--from translate` (the matrix name) re-runs every instance.
- Several axes give the cartesian product, last axis fastest:
  `{ lang: [en, ru], size: [375, 768] }` → `build-en-375`, `build-en-768`, ….
  No `include` / `exclude`; skip a combination with the instance's `if`.
- An axis is a list or a string split on commas — usually
  `${inputs.<name>}`, so `--input langs=en,de` changes the instance set. A list
  computed by a job (`${jobs.*}`) is rejected: the instance set must be known
  before the run.
- Values must be slugs (`en`, `level-2`, `375`); `en-US` or `1.5` is a parse
  error. Keep a short key on the axis and look up the long text in the step.
  At most 64 instances per matrix; duplicates and id collisions are errors.
- `${matrix.<axis>}` works in the wiring (`needs`, `if`, `lane`, `display`),
  in `with`, and anywhere in a job described in place. A job file attached
  with `uses:` does not see it — pass it: `with: { lang: "${matrix.lang}" }`.
- `needs`, `context_upstream` and `loops.<id>.jobs` may name the matrix:
  that means every instance. Outputs, status and data exist only per
  instance: `${jobs.translate-ru.output.x}`; `${jobs.translate.output.x}` is
  a lint error that lists the instances. Pairwise wiring between two
  matrices with the same axis: `needs: ["translate-${matrix.lang}"]` (quoted:
  `{` is YAML syntax in a flow list).
- In `if`, put the axis in as text, quoted: `if: "'${matrix.lang}' != 'ru'"`.
- **Trees decide parallelism.** By default instances share the job's tree and
  run one after another, each on top of the previous one's edits, whatever
  `concurrency` says; lint warns once per matrix when `concurrency > 1`. For
  parallel instances use `workspace: { tree: own }` on the matrix job (or
  `scope: job`) in `worktree` / `copy` mode. Trees do not merge by
  themselves: the next job gets the instances' outputs, and their files only
  through a `merge_trees` step — see [merge_trees](#merge_trees-step).
- `session_group` on a matrix and `workspace.inherit: <matrix>` are errors.
- Add `lane: ${matrix.lang}` if the instances are lanes for `merge-lanes`.

## Steps

Steps of a job run in order. Every step has an `id`. Common keys: `env`,
`context`, `timeout`, `budget`, `expect`, `attempts`, `on_fail`, `external`.
Exactly one kind key per step.

Give every step a `timeout`: a hung CLI produces no spend, so a budget alone
never stops it. On expiry the step gets SIGTERM, then SIGKILL after 30 s, and
fails with reason `timeout`.

### agent step

```yaml
- id: plan
  agent: claude               # optional; inherited step → job → pipeline → config
  model: opus                 # or model_tier: deep; effort: high
  session: analysis           # optional named session inside the job
  prompt: file:./prompts/plan.md      # or inline text
  context: [docs/spec.md]
  output_schema: ./schemas/plan.json  # structured JSON output
  permissions:
    mode: acceptEdits         # backend vocabulary
    allow: [Read, Edit, "Bash(npm *)"]
    deny: ["Bash(rm *)"]
    enforce: strict           # inherit (default) | strict
  timeout: 20m
  budget: { tokens: 120k }
  expect: [{ schema: ./schemas/plan.json }]
  attempts: { max: 3, escalation: [{ include_failure: true }, { include_failure: true, model: opus }] }
```

- The step is identified as an agent step by `prompt`. Prompt files are
  templated with `${params.*}`, `${inputs.*}`, `${project.*}`, `${jobs.*}`;
  write `$${` for a literal `${`.
- Without `permissions` the agent is refused at its first file write.
- `permissions.mode` is the backend's own vocabulary: Claude Code permission
  modes (`plan`, `acceptEdits`, `auto`, …), Codex sandbox modes (`read-only`,
  `workspace-write`, `danger-full-access`). Codex accepts but does not apply
  `allow` / `deny` / `enforce`.
- `enforce: strict` turns `allow` into a boundary: user-level backend settings
  are not read at all, an unnamed tool is denied, only declared `mcp` servers
  start. It conflicts with permissive modes (`auto`, `acceptEdits`, `dontAsk`,
  `bypassPermissions`) — lint rejects the pair. `Bash(burnex data *)` is
  granted implicitly.
- A nearer `permissions` block replaces the outer one whole; lists are not
  merged.
- The agent never receives secrets.

`mcp` (pipeline, job or step; the nearest block replaces the outer one; `{}`
removes inherited servers):

```yaml
mcp:
  docs: { url: https://mcp.example.com/mcp, headers: { X-Client: burnex } }
  local: { command: [node, ./mcp/server.js], env: { PROJECT: "${params.project}" } }
```

Under `enforce: strict` a server's tools still need an `allow` entry
(`mcp__<server>` or `mcp__<server>__<tool>` for Claude Code).

### run step

```yaml
- id: test
  run: [npm, test]            # argv list — preferred
  timeout: 10m
  expect: [{ exit_code: 0 }]
  on_fail: { analyze: claude, prompt: file:./prompts/triage.md }
```

- A string `run:` goes through `sh -c` (or the nearest `shell:` prefix).
  `${jobs.*.output.*}` and `${steps.*.output.*}` are rejected in string form —
  model-produced data belongs in argv, not in a command line. The same rule
  covers an argv that itself starts a shell with a command flag
  (`[sh, -c, '…']`, `[bash, -lc, '…']`, `env zsh -ec`, the configured
  `shell`), service `run`, and `cmd` predicates. Pass the value as a positional
  argument after the script — `[sh, -c, 'deploy "$1"', _, "${jobs.plan.output.target}"]`
  — or through `env` or a file.
- With `output_schema` the step's whole stdout must be one JSON document; it
  becomes the step's structured output (usable by `schema`, `output.from`,
  `${jobs.<id>.output.*}`).
- `on_fail` is accepted but **not executed** by this engine version: no agent
  is called and no `analysis.md` is written; lint warns. For failure analysis
  use a triage job (`needs: all`, `on: failure`) with an agent step.
- `skip_exit_code: 78` (step, job, wiring or pipeline root; nearest wins;
  1..255) turns that exit code into "nothing to do": the step and the job
  become `skipped`, remaining steps do not run, and `fail_fast` is not
  triggered. The step sees the value as `$BURNEX_SKIP_EXIT_CODE`. Pick a rare
  code, never 1, 2, 126, 127 or 128+n.
- `secrets: [name]` delivers declared secrets to this process only.

### script step

```yaml
- id: cleanup
  script: cleanup.py          # layered name, ./relative path, or absolute path
  args: ['--dry-run']         # list only; no shell involved
  runner: uv                  # optional; else file extension, then shebang
  input: { slug: "${jobs.plan.output.slug}" }
  output_schema: ./schemas/cleanup.json
```

The script reads `$BURNEX_INPUT` (JSON written by the engine) and writes
`$BURNEX_OUTPUT` (JSON, its structured output). stdout is just a log. In
`input`, a string that is exactly one substitution keeps its original type
(object, list, number). `node` / `node-ts` runners also accept a default
export: `export default async (input) => output`.

### Reusable step (`uses`)

```yaml
- id: changed
  uses: changed-files         # .burnex/steps/changed-files/step.yml, ~/.burnex/steps, built-in
  with: { ref: HEAD, include_untracked: true }
```

Manifest `.burnex/steps/<name>/step.yml`:

```yaml
version: 1
kind: step
name: changed-files           # must equal the directory name
description: Files of the working tree changed relative to ref.
file: ./main.mjs              # same input/output contract as script
params:                       # JSON Schema of the whole `with` object
  type: object
  properties:
    ref: { type: string, default: HEAD }
output_schema: ./output.schema.json
```

`script`, `args`, `runner`, `input`, `output_schema` are not allowed next to
`uses`; the manifest owns them. Lint checks `with` against `params`.

### merge_trees step

```yaml
- id: merge
  merge_trees: { from: [translate, visual] }   # job ids or matrix names
```

Folds the files of finished jobs that ran in their own trees (`tree: own`,
another named tree) into the tree of this job, in `from` order; a matrix name
means all its instances. Each job's contribution is the diff between its
anchors (what `burnex apply --job` applies), applied with `git apply --3way`
through a private index, so the job's index is untouched. All or nothing: on a
conflict the step fails naming the files and both trees, the tree is rolled
back, and `burnex resume` continues after you fix the cause (usually: one file
per instance). Skipped or failed sources are listed, not merged. Output:
`{ merged, unchanged, skipped, files }`; `burnex status` prints a merge line.
Works in `worktree` and `copy` modes; lint rejects it in `cwd`, for unknown
names, for jobs not upstream (add them to `needs`) and for jobs in the same
tree. Whole-run `burnex apply` skips jobs already merged this way.

### review, discuss, decision

Multi-agent review, pre-implementation discussion and human gates are step
kinds too — see [collaboration.md](collaboration.md).

### external and shadow runs

`external: true|false` on `agent`, `run`, `script`, `uses` steps declares
whether the step acts outside the machine (push, publish, message).
`burnex run --shadow` executes local steps and only records external ones
(`action-<n>.json`), answering "what would this run do outwards". In shadow
mode every such step must declare `external`, otherwise the run is refused
before it starts. The flag is the author's claim; the engine does not sandbox.

## expect predicates

`expect` is a list; predicates are evaluated in order. A step with an empty
`expect` still checks its exit code.

| Predicate | Passes when |
|---|---|
| `exit_code: 0` | process exit code matches |
| `file_exists: <path>` | file exists (path from the working directory) |
| `schema: <path>` | structured output validates against the JSON Schema |
| `matches: /re/` / `not_matches: /re/` | text result (agent `result`, or stdout of `run`) matches / does not |
| `changed_only: [glob]` | every file changed since the step started is inside the globs (`**` crosses `/`); `[]` means "changed nothing" |
| `cmd: "..."` | the shell command exits 0 |
| `script: <path>` | the check file exits 0; may write `{ "reason": "…" }` to `$BURNEX_OUTPUT` |
| `knowledge_valid: true` | repository memory passes `check` (needs a configured knowledge practice) |
| `judge: "<claim>"` | a separate agent call answers `{ pass, reason }` |

- `changed_only` checks boundaries, not that work happened — an agent that
  changed nothing passes. Lint warns when it is the only predicate.
- `judge` is advisory unless `hard: true`. It may name its own `agent` and
  `model`. The judge sees only the claim, the step's task and the step's
  output — not the step's context, not project files — so phrase the claim so
  it can be verified from the output alone. It is skipped when a hard
  structural predicate already failed, and its spend counts toward budgets.
- Plugins may add predicates; `burnex schema` lists what this project has.

## attempts, until, loops

Three retry levels, nested as: job attempt → `until` iteration → step → step
attempt.

**Step `attempts`** — retry one step on the same tree:

```yaml
attempts:
  max: 3
  escalation:                 # optional, one entry per retry
    - include_failure: true   # feed the failed attempt's output to the next
    - include_failure: true
      model: opus             # and/or switch model
```

With `session: shared` the failed attempt stays in the dialog; use
`per_step` if the retry must start clean.

**Job `attempts: { max: N }`** — the failed job discards its changes (only the
paths it touched are rolled back; requires git) and reruns from its first step
with fresh sessions, `data` and `outputs`. No `escalation`. Retried only for
`expect_failed`, `timeout`, `spawn_failed`, `until_not_met`. External side
effects of the steps happen again.

**`until`** — repeat all steps of one job until a check passes:

```yaml
until:
  max_iterations: 4           # required
  check:
    - cmd: npm test
```

All steps run → `check` → if it failed, the failing check's output (tail,
truncated to `context.note_max_tokens`) is added to the next iteration's agent
context. Sessions restart every iteration; step attempts reset. A step that
exhausts its own `attempts` fails the job without another iteration.
Exhausting iterations gives `failed` with reason `until_not_met`.

**`loops`** — repeat a *group of jobs* in passes ("check → fix"):

```yaml
loops:
  fix-loop:
    jobs: [check, fix]        # members; exactly one entry point
    while: "jobs.check.status != 'success'"   # continue condition; default: a member failed
    max_iterations: 3         # required
    cost: 5                   # shared money cap for all passes
    wallclock: 1h
```

- `while` may read only `jobs.<member>.{status,output,data}` and
  `loop.{id,iteration,max_iterations}`.
- Members can use the same values in any job field resolved at run time
  (prompt, `run` argv, `env`, `with`/`input`, `expect`) as
  `${loop.id}`, `${loop.iteration}` (from 1) and `${loop.max_iterations}`,
  re-resolved every pass, and as `loop.*` in the member's own `if`
  (`if: "loop.iteration > 1"`). Referencing `${loop.*}` from a non-member, a
  pipeline-level field or `display` is a lint error.
- On pass N > 1 every `agent` step of every member automatically receives a
  note about pass N − 1 (like the failed-`check` note of `until`): why another
  pass was needed (the `while` expression, or "a member failed") and, per
  member, its status, the failing step with its reason and failed `expect`
  predicates, or its published output and `data`. Capped by
  `context.note_max_tokens`; empty on pass 1. There is no substitution for
  the previous pass's output — `run` steps read it from the tree or `data`.
- Jobs outside the loop that depend on a member wait for the verdict and run
  once, seeing the last pass. A loop that did not end with `done` counts as a
  failed dependency (`loop_exhausted`).
- A new pass continues the tree of the previous one; member sessions, `data`,
  and outputs reset. A member's `budget` applies per pass.
- Members may not use `needs: all` or `session_group`; loops do not nest or
  overlap; no non-member job may sit between members.
- Member side effects repeat every pass — put publishing in a job below the
  loop.

## Passing values between jobs

| Mechanism | Declared by | Read as | Use for |
|---|---|---|---|
| Structured output | `output: { from: <step>, schema }` on the job | `${jobs.<id>.output.<field>}`; also auto-injected into downstream agent context | model results, typed data |
| Data | `data: [key]` + `burnex data set key value` inside a step | `${jobs.<id>.data.<key>}`, `if`, `display` | flat strings, dashboard labels |
| Outputs file | `outputs: [key]` + `echo "key=value" >> "$BURNEX_JOB_OUTPUTS"` in a `run` step | `$NEEDS_<JOB>_<key>` in steps of *direct* dependents | values for shell commands |
| Files | — | the shared working tree | code, large artifacts |

- Declare `output: { from: <step> }` explicitly on every job whose output is
  read downstream. A job without the `output` key publishes nothing — also
  when its last step is a `decision`, `review` or schema'd agent step — and
  lint rejects a reference to it ("работа … выхода не объявляет").
- Lint checks every `jobs.<id>.output.<field>` — in substitutions, `if` and a
  loop's `while` — against the producer's schema (`output.schema`, the step's
  `output_schema`, or the schema a step kind such as `decision` declares). A
  field missing from a closed schema (`additionalProperties: false`) is an
  error, from an open one a warning; both name the closest declared field.
  Close your output schemas so typos are caught before the run.
- At run time a reference to a missing key or to a job that failed or was
  skipped is a failure with an explanation, never an empty string.
- `data` keys are fail-closed: an undeclared key is rejected on write and
  fails the job if written around the command.
- `NEEDS_BUILD_sha`: job id upper-cased with non-alphanumerics replaced by
  `_`; the key is kept as written. In a document write the literal as
  `$NEEDS_BUILD_sha` or `$${NEEDS_BUILD_sha}` (plain `${…}` is an engine
  substitution).
- Never pass secrets through outputs or data: both land in `status.json`.
- Run-level labels: `burnex data --run set description|result "<text>"`.

## Substitutions and expressions

`${space.name}` in strings:

| Space | Available | Resolved |
|---|---|---|
| `inputs.*` | pipeline document | at parse |
| `params.*`, `job.lane` | job file | at parse |
| `project.check\|tools\|edit_paths\|spec.dir\|spec.rules\|spec.tool\|spec.check` | everywhere | at parse; error if not declared |
| `jobs.<id>.status`, `jobs.<id>.output.*`, `jobs.<id>.data.*` | jobs downstream of `<id>` | before the job runs |
| `run.id`, `run.dir`, `run.workspace`, `run.scratch` | everywhere | before the job runs |
| `env.<NAME>` | declared `env` of the job (not secrets) | before the job runs |
| `services.<name>.url\|port\|host`, `service.*` | the job declaring the service | before the job runs |
| `matrix.<axis>` | wiring and in-place body of a matrix job | at parse |
| `steps.<id>.output.*` | fields of later steps of the same job | right before the reading step runs |

- `${project.tools}` and `${project.edit_paths}` are lists: inside a list
  element they expand to one element per value
  (`"Bash(${project.tools} *)"` → `Bash(npm *)`, `Bash(npx *)`, …). They are an
  error in scalar fields.
- Numeric fields (`concurrency`, `max_iterations`, `attempts.max`,
  `rate_limit_pct`, `skip_exit_code`, `exit_code`) accept only `${inputs.*}` /
  `${params.*}`, and no `k`/`M`/`h` suffixes.
- `${steps.<id>.output.<field>}` reads the validated structured output of an
  earlier step of the same job (`agent` / `run` with `output_schema`,
  `script`, `review`, `discuss`). Lint checks that the step exists, comes
  earlier, produces output and declares the field. It is allowed only in step
  fields (`prompt`, `run` as a list, step `env`, `input`, `with`, `expect`),
  not in job-level fields. On resume a reused step carries its output over.
- Expressions (`if`, `while`): comparisons, `and`, `or`, `not`, field access
  over `inputs`, `params`, `run`, `env`, `jobs.<id>.status|output|data`,
  plus `x in y` / `contains(y, x)` (list element or substring) and `len(x)`
  (string, list or object size). `'ru' in inputs.langs` is a substring test on
  a comma-separated input. `len` / `in` over a number or bool known before the
  run is a lint error. Write "not in" as `not (x in y)`. Anything more complex
  belongs in a `run` step.

## Workspace

```yaml
workspace:
  mode: cwd | worktree | copy
  scope: run | job            # pipeline only, default run
  trees: [main, b]            # pipeline only, with scope: run
```

| mode | Effect | Cost |
|---|---|---|
| `cwd` (default) | jobs edit the launch directory in place | no isolation; lint warns with `concurrency > 1` |
| `worktree` | detached git worktree from `HEAD` at run start | needs git; uncommitted changes are not included; result returns via `burnex apply` |
| `copy` | copy of the launch directory | slow, large; works outside git and with uncommitted changes |

- `scope: run`: one tree per run; jobs go through it one at a time and see each
  other's files, dependencies and caches. Declare extra `trees` and put a job
  on one with `workspace: { tree: b }` (or `tree: own`) to run in parallel.
- `scope: job`: every job gets its own tree, seeded from the tree of its
  dependency. With several dependencies — including `needs: all` — name the
  source: `workspace: { inherit: <job> | none }`, or give the job
  `workspace: { mode: cwd }` if it only reports; lint rejects the job
  otherwise.
- Only one job runs in a tree at a time. Trees never merge by themselves: a
  job depending on a job in another tree gets its outputs, not its files.
  Inside the run bring files into a job's tree with a
  [`merge_trees`](#merge_trees-step) step; into the checkout after the run
  with `burnex apply` or `burnex merge-lanes`. Lint warns about an own tree
  that dependent jobs need but nobody merges.
- A job may override `mode` (for example a final `cwd` job in a `worktree`
  pipeline to touch the real checkout).
- `worktree` extras: `source: commit` pins `HEAD` once for all later
  worktrees; `preserve_local_changes: true` lets `merge-lanes` publish on top
  of local edits; `live_files: [{ path, writeback: always, commit_on_success }]`
  syncs named files with the checkout.

## Sessions

Agent steps of a job share one agent session by default (`session: shared`):
later steps see the earlier dialog, and the job context is sent once.
`session: per_step` gives every step a fresh session. Named sessions
(`session: writing` on steps) split a job into several dialogs.

Trade-offs to decide deliberately:

- With `shared`, `resume` reruns the whole job (a step's result depends on the
  dialog). `per_step` allows step-level resume.
- A new `until` iteration, job attempt or loop pass always starts sessions
  over.
- `session_group: <name>` on several attach sites makes those jobs continue
  one dialog. Requirements: ordered by `needs`, same tree, no `until`, no job
  `attempts.max > 1`, not a loop member. It often costs more than it saves
  (the inherited dialog is resent as a prefix on every turn); use it only when
  an upstream job gathered expensive knowledge that several jobs reuse.
- The same session alias on two different agents is two separate sessions.

## Context

```yaml
context:
  - AGENTS.md                          # path
  - "src/**/*.kt"                      # glob, expanded sorted
  - text: Generated files in build/ are off limits.
  - { path: reports/plan.json, mode: inline }      # inline | reference | auto
  - { path: "changes/${params.change}/**/*.md", required: true }
  - item_refs: ${run.dir}/item-a.json  # goal/details files of a backlog item
  - knowledge: index                   # or { scope: "src/**" } / { id: x, budget: 4k }
```

- Levels merge pipeline → job → step, after an automatic block with upstream
  job outputs (control with `context_upstream`).
- `mode: auto` inlines files below `context.inline_threshold`, passes larger
  ones as a path for the agent to read.
- A glob that matches nothing is silently empty — add `required: true` when
  the step must not run without it.
- The assembled context is capped by `context.max_tokens` (override with
  `context_max_tokens` at any level) and checked before the backend starts.
- `context_inherit: false` drops inherited context; `context_exclude: [glob]`
  drops part of it.
- Claude Code still loads its own `CLAUDE.md`, hooks and MCP unless the step
  uses `enforce: strict`; do not duplicate that content in `context`.
- Inspect without running: `burnex context <pipeline> --job <j> --step <s>`.

## Budget

```yaml
budget:
  tokens: 2M            # in + out + cache_write + weighted cache_read, over all API calls
  cost: 20              # USD; "$20.50" also accepted
  wallclock: 2h         # from the start of its own scope
  rate_limit_pct: 80    # share of the subscription rate-limit window
  on_exceed: stop       # stop | wait
```

- Three levels: pipeline, job, step. Whichever cap is hit first applies.
- `tokens` is traffic, not context size: an agent session resends its prefix
  on every turn, so traffic is typically an order of magnitude above the
  largest single request.
- `cost` is checked only at attempt boundaries, so allow headroom of one
  attempt. It does nothing when the backend reports no price and the model is
  not in the price catalogue — the run prints a warning; protect such steps
  with `tokens`.
- `on_exceed: wait` sleeps until the subscription window resets (bounded by
  `defaults.max_wait`, 6 h by default). The time asleep is not counted toward
  any `wallclock`. It never rescues `tokens`, `wallclock` or `cost` caps.
- After a budget stop only jobs with `budget_exempt: true` still run.
- Worst case of a job ≈ Σ(step budget × `attempts.max`) × `max_iterations` ×
  job `attempts.max`, capped by the job budget.

## Environment and secrets

Merge order: process env → `env_files` → pipeline `env` → wiring `env` → job
`env` → step `env` → `BURNEX_*` (not overridable) → `env_deny` removes →
secrets.

Injected into every step: `BURNEX_RUN_ID`, `BURNEX_RUN_DIR`, `BURNEX_BIN`
(the engine of this run — call it instead of `burnex` from steps),
`BURNEX_JOB`, `BURNEX_JOB_DIR`, `BURNEX_STEP`, `BURNEX_STEP_DIR`,
`BURNEX_ATTEMPT`, `BURNEX_JOB_ATTEMPT`, `BURNEX_JOB_ATTEMPT_MAX`,
`BURNEX_WORKSPACE`, `BURNEX_ARTIFACTS`, `BURNEX_SCRATCH` (scratch directory
outside the tree, invisible to `changed_only`).
Conditional: `BURNEX_JOB_OUTPUTS` (`run` steps), `BURNEX_INPUT` /
`BURNEX_OUTPUT` (`script`, `uses`), `BURNEX_SKIP_EXIT_CODE`,
`BURNEX_LOOP` / `BURNEX_LOOP_ITERATION` / `BURNEX_LOOP_ITERATION_MAX` (loop
members), `BURNEX_PREV_FAILURE` (retry after a failure), `NEEDS_<JOB>_<key>`.
Print `env | grep BURNEX_` in a `run` step when unsure what a step receives.

`env_deny` globs (built-in defaults include `*_TOKEN`, `*_SECRET`, `*_KEY`)
strip variables from every step. Declaring a variable in `env` that
`env_deny` removes is a lint error.

```yaml
secrets:
  gh-token: { provider: env-file, file: .env.local, key: GITHUB_TOKEN, env: GITHUB_TOKEN }
  npm-token: { provider: keychain, service: registry.npmjs.org, account: alice }  # macOS
jobs:
  release:
    steps:
      - id: publish
        run: [gh, release, create, "${inputs.tag}"]
        secrets: [gh-token]
```

Secrets are declared only in the pipeline document and delivered only to
`run` / `script` / `uses` steps that name them. Agent steps, judges and
`expect` checks never get them. Values must be at least 8 characters and
single-line; they are masked as `***` in logs (not in files the step writes,
nor in derived forms such as base64).

## Agent, model, tier, effort

`agent`, `model`, `model_tier`, `effort` may be set on the pipeline root, a
job (body or wiring) and an agent step; each is inherited independently
step → job → pipeline → configuration.

- Model: explicit `model` → `backends.<agent>.model_tiers.<tier>` →
  `backends.<agent>.default_model`. An explicit `model` at any level beats a
  tier at any level.
- Built-in tiers: `max`, `deep`, `balance`, `fast`, `mini`. Prefer tiers over
  model names when a pipeline must run on several backends or machines.
- Users can override per pipeline and per step in configuration
  (`pipeline_agents`, `step_agents`, `agent_policy`) and per run with
  `burnex run --agent`. See [config.md](config.md).
- Verify the outcome: `burnex config --pipeline <file>` prints agent, model
  and effort of every step with the layer each came from.
