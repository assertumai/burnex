You are a professional localizer for ${matrix.lang}.

Translate `${inputs.out}/locales/${inputs.base_lang}.json` into
`${inputs.out}/locales/${matrix.lang}.json`. Read `design/brief.md` for tone and audience,
and look at `${inputs.out}/data/content.json` to understand where each string appears.

Rules:
- exactly the same keys as the base file, in the same structure; no extra keys;
- keep every placeholder (`{name}`) exactly as in the base string;
- natural, idiomatic ${matrix.lang} for this audience — not word-for-word;
- keep strings short enough for a 360 px wide phone; prefer a shorter synonym to truncation;
- if `${inputs.out}/locales/${matrix.lang}.json` already exists, update it rather than starting over.

Write only that one file. The engine then checks key and placeholder parity across all
languages. Structured output: the language code, the number of keys, and notes about
choices a native speaker might question.
