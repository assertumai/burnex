A run of the web-product pipeline failed. Explain what went wrong and how to continue.

Material:
- `.burnex-qa/status.txt` — `burnex status` of this run: which job failed and the reason;
- `.burnex-qa/summary.md`, `.burnex-qa/*.json` and `.burnex-qa/history/`, if present — QA results;
- `design/` — brief, design and owner feedback, if the run got that far.

The run id is `${run.id}`. Deliverable — the structured output only:
- `failed_job` and `cause` — the first real failure, not its consequences;
- `evidence` — the line or file that shows it;
- `next_steps` — what the owner should change (an input, the budget, a prompt, the project setup);
- `resume` — the exact command, e.g. `burnex resume ${run.id} --from <job>`, or empty
  when a fresh run is the better choice (say why in next_steps).

Common causes: no commit before the run (the run tree is built from HEAD), Playwright
missing in the project (`npm i -D playwright && npx playwright install chromium`, or
`--input skip_browser=true`), budget exhausted (raise `budget` in the pipeline or
`limits` in ~/.burnex/config.yml), a loop that ran out of passes (`qa_rounds`).

You are read-only. Be brief and specific.
