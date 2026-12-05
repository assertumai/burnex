import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { renderToStaticMarkup } from 'react-dom/server';

import { Markdown } from '../src/components/Markdown';
import { parseInline, parseMarkdown } from '../src/markdown';

/** Реплика агента размечается Markdown, но никогда не становится HTML. */

describe('реплика агента: разбор Markdown', () => {
  it('заголовки, списки, код и абзацы — блоками', () => {
    const blocks = parseMarkdown('# Plan\n\n- one\n- two\n\n```ts\nconst a = 1;\n```\nDone.');
    assert.deepEqual(
      blocks.map((block) => block.kind),
      ['heading', 'list', 'code', 'paragraph'],
    );
    assert.deepEqual(blocks[1], { kind: 'list', ordered: false, items: ['one', 'two'] });
    assert.deepEqual(blocks[2], { kind: 'code', lang: 'ts', text: 'const a = 1;' });
  });

  it('строчная разметка; подчёркивания внутри имени остаются текстом', () => {
    assert.deepEqual(parseInline('run `npm test` **now**'), [
      { kind: 'text', text: 'run ' },
      { kind: 'code', text: 'npm test' },
      { kind: 'text', text: ' ' },
      { kind: 'strong', text: 'now' },
    ]);
    assert.deepEqual(parseInline('file_path_name'), [{ kind: 'text', text: 'file_path_name' }]);
  });

  it('ссылка — только по http(s); иная схема остаётся текстом', () => {
    assert.deepEqual(parseInline('[a](https://x.test)'), [{ kind: 'link', text: 'a', href: 'https://x.test' }]);
    assert.deepEqual(parseInline('[a](javascript:alert(1))').map((span) => span.kind), ['text', 'text']);
  });

  it('разметка агента не попадает на страницу как HTML', () => {
    const html = renderToStaticMarkup(<Markdown text={'<img src=x onerror=alert(1)> **ok**'} />);
    assert.doesNotMatch(html, /<img/);
    assert.match(html, /&lt;img/);
    assert.match(html, /<strong>ok<\/strong>/);
  });

  it('таблица GFM — таблицей с выравниванием; строка с чертой без разделителя — абзац', () => {
    const blocks = parseMarkdown('| Check | Result |\n|:--|--:|\n| lint | ok |\n| `a\\|b` |\n\nafter');
    assert.deepEqual(blocks[0], {
      kind: 'table',
      align: ['left', 'right'],
      head: ['Check', 'Result'],
      rows: [
        ['lint', 'ok'],
        ['`a|b`', ''],
      ],
    });
    assert.equal(blocks[1]?.kind, 'paragraph');
    assert.deepEqual(parseMarkdown('a | b\nnot a table').map((block) => block.kind), ['paragraph']);
    const html = renderToStaticMarkup(<Markdown text={'| A | B |\n|---|---|\n| **x** | <b>y</b> |'} />);
    assert.match(html, /<th><span>A<\/span><\/th>/);
    assert.match(html, /<td><strong>x<\/strong><\/td>/);
    assert.match(html, /&lt;b&gt;y/);
  });
});
