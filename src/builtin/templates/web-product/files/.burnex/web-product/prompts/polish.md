The owner looked at the live product and asked for changes. Their words are the newest
entry in `design/feedback.md` — that is the task. Earlier entries still apply.

Make the requested changes in `${inputs.out}/`, keeping the agreed design
(`design/design.md`) except where the owner overrides it. New or changed text goes into
every locale file in `${inputs.out}/locales/` (translate it for each language), never into code.

After you finish, the engine re-runs the static and browser checks; if a previous
attempt failed them, the findings are included above — fix those first.

Do not edit files outside `${inputs.out}/` and `design/`. Do not claim checks pass.
