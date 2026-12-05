Design the first version of this web product. You are one voice in a design review;
argue for what your role knows best and be concrete.

The brief is in `design/brief.md`; owner comments, if any, are in `design/feedback.md`.
The original request was: ${inputs.prompt}

Hard constraints (not up for debate):
- one static page: `index.html` plus local JS, CSS, images and audio; no build step
  or at most a trivial one; nothing loaded from the network at runtime;
- touch-first, works on a phone in portrait and landscape, on a tablet and on desktop
  (mouse and keyboard);
- every user-visible string comes from `locales/<lang>.json` (languages: ${inputs.langs},
  base ${inputs.base_lang}); the page picks the language from `?lang=<code>`, then
  `navigator.language`, then ${inputs.base_lang}; placeholders look like `{name}`;
- content (levels, sections, cards…) lives in `data/content.json`, not in code.

Decide, with the reasons and the options you rejected:
1. mechanics or interaction model — the core loop in detail, controls per input type;
2. content plan — how many levels/sections, how difficulty or depth grows;
3. visual direction — layout per screen, palette, typography, motion, sound (if any);
4. technical shape — files and modules, state, rendering (DOM, canvas, SVG), performance budget;
5. i18n — text expansion, fonts for every language, numbers and plurals;
6. how the result can be verified automatically in a headless browser.

Do not write code. Do not reopen the hard constraints.
