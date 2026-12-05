Review the web product in `${inputs.out}/` as if it shipped today.

Material in the working tree:
- `design/brief.md` (success criteria) and `design/design.md` (the agreed design);
- `.burnex-qa/summary.md` — the engine's checks for this pass (all green, or you would not be asked);
- `.burnex-qa/shots/` — screenshots per screen size and language (`<viewport>-<lang>.png`);
- `.burnex-qa/browser.json`, `.burnex-qa/static.json`, `.burnex-qa/i18n.json` — raw check reports;
- `.burnex-qa/history/` and `design/feedback.md` — earlier passes and owner comments.

Report only problems a user would notice or that will break soon, each with concrete
evidence (a screenshot file, a file and line, a key) and a concrete fix. Severity:
`critical` — the product does not work for its main purpose; `major` — a success
criterion is not met or a screen is broken on some size or language; `minor` — polish.

Verdict `changes_requested` if any finding is critical or major, otherwise `approve`.
You are read-only.
