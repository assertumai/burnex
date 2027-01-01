---
name: burnex-canvas
description: Read and edit Burnex canvases — shared infinite boards with sticky notes, shapes, connectors, frames, Markdown documents and screen mockups that a human sees live in the browser. Use this skill whenever the user asks to draw or update an architecture diagram, flow, mockup, brainstorm or document "on the board", "on the canvas" or "на доске/холсте", to read what they sketched there, or when the project has a .burnex/canvas directory.
---

# Burnex canvas

A canvas is a board stored in `.burnex/canvas/<board>/board.yml`. A human edits
it in the browser while you edit it with `burnex canvas`. Your changes appear on
their screen within a second, signed with your name.

Do not edit `board.yml` by hand: commands lock the file, check versions and keep
the human's concurrent edits.

`burnex canvas --help` lists every command, object type and field.

## Workflow

1. `burnex canvas list` — find the board, or `burnex canvas create "Title"`.
2. `burnex canvas read <board>` — objects with `id` and `rev`. On a large board
   narrow it: `--frame <id>`, `--ids a,b` or `--area x,y,w,h`.
3. Send one batch with `burnex canvas apply <board> - --by <your name>`.
4. `burnex canvas layout <board> --by <your name>` if you drew a diagram.
5. `burnex canvas export <board> --out /tmp/board.png` and **look at the image**.
   Fix overlaps, cut text and crossed lines before you report.

Use your own agent name in `--by` (`claude`, `codex`), the same one every time.

## A diagram in one batch

```bash
burnex canvas apply payments - --by claude <<'JSON'
{ "ops": [
  { "op": "add", "object": { "id": "web", "type": "shape", "shape": "rounded", "text": "Web app", "color": "blue" } },
  { "op": "add", "object": { "id": "api", "type": "shape", "shape": "rounded", "text": "Payments API" } },
  { "op": "add", "object": { "id": "db", "type": "shape", "shape": "cylinder", "text": "Ledger", "color": "green" } },
  { "op": "add", "object": { "id": "web-api", "type": "connector", "from": "web", "to": "api", "text": "HTTPS" } },
  { "op": "add", "object": { "id": "api-db", "type": "connector", "from": "api", "to": "db" } }
] }
JSON
burnex canvas layout payments --by claude
```

Give objects readable ids: later you and the human refer to them. Skip `x`, `y`,
`w`, `h` when `layout` will place the objects or the text should set the size.

## Changing what exists

`update` and `delete` need the `rev` you read:

```json
{ "op": "update", "id": "api", "rev": "1f0c9a2b", "set": { "text": "API gateway", "color": null } }
```

`null` removes a field. A batch applies whole or not at all. If someone changed
the object after you read it, the command exits with code 1 and returns
`conflicts` with the `current` object. Read it, decide whether your change still
makes sense, and resend with the new `rev`. Do not reach for `--force`: it
overwrites the human's work.

Deleting an object also deletes connectors attached to it.

## Choosing objects

- **Architecture and flows:** `shape` and `connector`. Group parts of a system
  with `frame`: create the frame around its objects with explicit coordinates,
  and `layout` arranges the inside and resizes the frame.
- **Ideas and comments:** `sticky`. Keep one thought per note.
- **Longer writing:** `doc` with Markdown. Without `h` it grows to fit the text.
- **Screen mockups:** `browser` or `phone` as the screen, then `button`, `input`,
  `placeholder` and `text` on top with explicit coordinates.
- **Pictures:** `burnex canvas image <board> file.png --by <your name>`.

Work next to what the human placed: put new objects in free space (`bounds` in
`read` shows what is taken), and do not move, restyle or delete their objects
unless asked. `layout` moves everything connected by arrows; limit it with
`--frame` or `--ids` when only your part needs arranging.
