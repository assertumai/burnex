Write `REPORT.md` at the root of the working tree: a short delivery report for the owner.

Sources: `design/brief.md`, `design/design.md`, `design/feedback.md` (if present),
`.burnex-qa/summary.md` and `.burnex-qa/history/`, and the product in `${inputs.out}/`.

Sections, in this order, under one `# <title>` heading:
- **What was built** — three to six sentences and the list of screens;
- **How to run it** — open `${inputs.out}/index.html` through any static server; languages and `?lang=`;
- **How it was verified** — copy the facts from the QA summaries: which checks ran on which
  screen sizes and languages, how many passes, what was fixed. If the browser check was
  skipped, say so plainly;
- **Known limitations** — honest, specific.

Copy numbers from the reports; do not invent results. Write only `REPORT.md`.
Structured output: the title and the list of known limitations.
