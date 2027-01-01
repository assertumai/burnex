import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import type { Context } from 'cordis';
import { renderToStaticMarkup } from 'react-dom/server';
import { parse } from 'yaml';

import { Refused } from '../src/canvas/api';
import { copies, created, dragHandle, moved, removed, resized, restacked } from '../src/canvas/edit';
import { arrowHeads, labelPoint, paintOrder, route, snap, withContents } from '../src/canvas/geometry';
import { Markdown } from '../src/canvas/markdown';
import { applyOps, change, inverse, type CanvasObject, type Line, type Objects, type Op, type Shape } from '../src/canvas/model';
import { ObjectView } from '../src/canvas/ObjectView';
import { PALETTE } from '../src/canvas/palette';
import { BoardSync } from '../src/canvas/sync';
import { ProjectBoards } from '../src/pages/Canvas';
import { bindRouterKernel, hrefForTarget } from '../src/router';
import { BUILTIN_SCREENS } from '../src/screens/index';

/** Холст: общая с Rust геометрия, правки, сведение с сервером и разметка. */

const vectors = JSON.parse(readFileSync('rust/vectors/canvas.json', 'utf8')) as {
  routes: { name: string; line: Line; points: number[][]; curve: boolean; label: number[]; head: number[][]; from: Tied; to: Tied }[];
  palette: Record<string, string[]>;
};
interface Tied {
  x: number;
  y: number;
  w: number;
  h: number;
  shape: Shape | null;
}

const ADDRESS = { project: 'p', board: 'b' };
const sticky = (x: number, extra: Partial<CanvasObject> = {}): CanvasObject => ({ type: 'sticky', x, y: 0, w: 100, h: 100, text: 'a', ...extra });
const BOARD: Objects = {
  a: sticky(0),
  b: sticky(300),
  line: { type: 'connector', from: 'a', to: 'b' },
  frame: { type: 'frame', x: -50, y: -50, w: 200, h: 200 },
};

function near(actual: unknown, expected: unknown, what: string): void {
  const flat = (value: unknown): number[] => (Array.isArray(value) ? value.flatMap(flat) : [value as number]);
  const [left, right] = [flat(actual), flat(expected)];
  assert.equal(left.length, right.length, what);
  left.forEach((value, index) => assert.ok(Math.abs(value - (right[index] as number)) < 1e-6, `${what}: ${JSON.stringify(actual)}`));
}

describe('холст: общее с Rust', () => {
  it('линии соединителей совпадают с выгрузкой', () => {
    for (const { name, line, from, to, points, curve, label, head } of vectors.routes) {
      const way = route(from, to, line);
      near(way.points, points, name);
      assert.equal(way.curve, curve, name);
      near(labelPoint(way), label, name);
      near(arrowHeads(way)[0], head, name);
    }
  });

  it('цвета совпадают с выгрузкой', () => assert.deepEqual(PALETTE, vectors.palette));
});

describe('холст: правки', () => {
  it('отмена возвращает доску, включая соединители удалённого объекта', () => {
    for (const ops of [removed(BOARD, ['a']), removed(BOARD, ['a', 'line', 'b']), moved(BOARD, ['a', 'b'], 10, 5), resized(BOARD, ['a', 'b'], { x: 0, y: 0, w: 400, h: 100 }, { x: 0, y: 0, w: 800, h: 50 }), [{ op: 'add', object: { ...sticky(5), id: 'c' } } as Op]]) {
      const after = applyOps(BOARD, ops);
      assert.notDeepEqual(after, BOARD);
      const back = applyOps(after, inverse(BOARD, ops));
      const bare = (objects: Objects): unknown => Object.fromEntries(Object.entries(objects).map(([id, { by: _by, ...object }]) => [id, object]).sort());
      assert.deepEqual(bare(back), bare(BOARD));
    }
    assert.deepEqual(Object.keys(applyOps(BOARD, removed(BOARD, ['a']))), ['b', 'frame']);
  });

  it('рамка тащит содержимое, а лежит под ним', () => {
    assert.deepEqual([...withContents(BOARD, ['frame'])].sort(), ['a', 'frame']);
    assert.equal(paintOrder(BOARD)[0], 'frame');
  });

  it('ручки меняют размер и не выворачивают объект', () => {
    const box = { x: 0, y: 0, w: 100, h: 50 };
    assert.deepEqual(dragHandle(box, 'se', 20, 10, false), { x: 0, y: 0, w: 120, h: 60 });
    assert.deepEqual(dragHandle(box, 'w', 500, 0, false), { x: 92, y: 0, w: 8, h: 50 });
    assert.deepEqual(dragHandle(box, 'nw', -100, 0, true), { x: -100, y: -50, w: 200, h: 100 });
  });

  it('копии связаны между собой, а не с оригиналом', () => {
    const { ops, ids } = copies(BOARD, BOARD, [30, 30], false);
    const after = applyOps(BOARD, ops);
    assert.equal(ids.length, 4);
    const line = ids.map((id) => after[id] as CanvasObject).find((object) => object.type === 'connector');
    assert.ok(ids.includes(line?.from as string) && ids.includes(line?.to as string));
    // Соединитель без своих концов на другую доску не едет.
    assert.equal(copies({ line: BOARD.line as CanvasObject }, {}, [0, 0], false).ops.length, 0);
  });

  it('порядок, прилипание и новый объект', () => {
    const after = applyOps(BOARD, restacked(BOARD, new Set(['a']), true));
    assert.equal(paintOrder(after).at(-1), 'a');
    assert.equal(snap({ x: 103, y: 500, w: 50, h: 50 }, [{ x: 0, y: 0, w: 100, h: 100 }], 6).dx, -3);
    assert.deepEqual(created('sticky', 'rect', { x: 0, y: 0, w: 0, h: 0 }, {}), { type: 'sticky', x: -90, y: -90, w: 180, h: 180, z: 1 });
  });
});

type Sent = { ops: readonly Op[]; answer: (seq: number, removed?: Objects) => void; fail: (error: Error) => void };

function synced(objects: Objects = BOARD): { sync: BoardSync; sent: Sent[] } {
  const sent: Sent[] = [];
  const sync = new BoardSync(ADDRESS, (_, ops) => new Promise((resolve, reject) => sent.push({ ops, answer: (seq, gone = {}) => resolve({ seq, removed: gone }), fail: reject })));
  sync.state({ seq: 1, title: 'T', objects });
  return { sync, sent };
}
const settle = (): Promise<void> => new Promise((resolve) => setImmediate(resolve));
const last = (sent: Sent[]): Sent => sent.at(-1) as Sent;
const text = (sync: BoardSync, id: string): string | undefined => sync.get().objects?.[id]?.text;
const retext = (sync: BoardSync, id: string, next: string): void => sync.commit([change(id, sync.get().objects?.[id] as CanvasObject, { text: next })]);

describe('холст: сведение с сервером', () => {
  it('правка видна сразу, уходит по порядку и не отскакивает до события потока', async () => {
    const { sync, sent } = synced();
    retext(sync, 'a', 'one');
    retext(sync, 'a', 'two');
    assert.ok(text(sync, 'a') === 'two' && sync.get().saving && sent.length === 1);
    last(sent).answer(2);
    await settle();
    assert.equal(sent.length, 2);
    last(sent).answer(3);
    await settle();
    assert.ok(text(sync, 'a') === 'two' && !sync.get().saving);
    sync.change({ seq: 2, title: 'T', set: { a: sticky(0, { text: 'one', by: 'human' }) }, removed: [] });
    assert.equal(text(sync, 'a'), 'two');
    sync.change({ seq: 3, title: 'T', set: { a: sticky(0, { text: 'two', by: 'human' }) }, removed: [] });
    assert.equal(text(sync, 'a'), 'two');
  });

  it('отмена человека не трогает правку агента', async () => {
    const { sync, sent } = synced();
    sync.commit(moved(BOARD, ['a', 'b'], 50, 0));
    last(sent).answer(2);
    await settle();
    sync.change({ seq: 2, title: 'T', set: { a: sticky(50, { by: 'human' }), b: sticky(350, { by: 'human' }) }, removed: [] });
    sync.change({ seq: 3, title: 'T', set: { a: sticky(900, { by: 'claude' }) }, removed: [] });
    assert.deepEqual([sync.get().activity?.by, sync.get().activity?.ids], ['claude', ['a']]);
    sync.undo();
    assert.equal(sync.get().objects?.a?.x, 900);
    assert.equal(sync.get().objects?.b?.x, 300);
    assert.match(sync.get().notice ?? '', /Kept as is/);
  });

  it('при конфликте остаётся правка агента, а текст человека — копией', async () => {
    const { sync, sent } = synced();
    retext(sync, 'a', 'human text');
    sync.change({ seq: 2, title: 'T', set: { a: sticky(0, { text: 'agent text', by: 'claude' }) }, removed: [] });
    last(sent).fail(new Refused(409, 'conflict', [{ op: 0, id: 'a', reason: 'changed', current: sticky(0, { text: 'agent text', by: 'claude' }) }]));
    await settle();
    assert.equal(text(sync, 'a'), 'agent text');
    assert.ok(Object.values(sync.get().objects ?? {}).some((object) => object.text === 'human text'));
    assert.match(sync.get().notice ?? '', /^“agent text” changed at the same time by claude/);
  });

  it('обрыв связи: правка ждёт снимка и не исчезает', async () => {
    const { sync, sent } = synced();
    retext(sync, 'a', 'offline');
    last(sent).fail(new TypeError('fetch failed'));
    await settle();
    assert.ok(!sync.get().online && sync.get().saving && text(sync, 'a') === 'offline');
    sync.state({ seq: 5, title: 'T', objects: BOARD });
    assert.ok(sent.length === 2 && text(sync, 'a') === 'offline');
    last(sent).answer(6);
    await settle();
    assert.equal(sync.get().saving, false);
  });

  it('повтор отменённого возвращает правку', async () => {
    const { sync } = synced();
    retext(sync, 'a', 'new');
    sync.undo();
    assert.equal(text(sync, 'a'), 'a');
    sync.redo();
    assert.equal(text(sync, 'a'), 'new');
  });
});

describe('холст: разметка', () => {
  const html = (source: string): string => renderToStaticMarkup(<Markdown text={source} />);

  it('Markdown: списки, задачи, таблица, код', () => {
    assert.match(html('# Тест\n\n- [x] раз\n  - два\n- три'), /<h1>Тест<\/h1><ul><li class="cv-task"><input[^>]*checked=""\/>раз<ul><li>два<\/li><\/ul><\/li><li>три<\/li><\/ul>/);
    assert.match(html('| A | B |\n|---|---|\n| 1 | 2 |'), /<th>A<\/th><th>B<\/th>.*<td>1<\/td><td>2<\/td>/);
    assert.match(html('```ts\na **b**\n```'), /<pre><code>a \*\*b\*\*<\/code><\/pre>/);
    assert.match(html('**ж** *к* `c` snake_case_name'), /<strong>ж<\/strong> <em>к<\/em> <code>c<\/code> snake_case_name/);
  });

  it('Markdown: чужая разметка и ссылки со сценарием не исполняются', () => {
    const out = html('<img src=x onerror=alert(1)> [x](javascript:alert) [ok](https://a.b/c)');
    assert.ok(!out.includes('<img') && !out.includes('href="javascript'));
    assert.match(out, /<a href="https:\/\/a\.b\/c" target="_blank" rel="noopener noreferrer">ok<\/a>/);
  });

  it('объекты всех видов рисуются и называют себя', () => {
    const all: Record<string, CanvasObject> = { ...BOARD, img: { type: 'image', src: 'ab.png', x: 0, y: 0, w: 9, h: 9, text: 'фото' }, pen: { type: 'draw', points: '0,0 5,5', x: 0, y: 0, w: 5, h: 5 }, doc: { type: 'doc', text: '# Д', x: 0, y: 0, w: 99, h: 99 }, db: { type: 'shape', shape: 'cylinder', text: 'БД', x: 0, y: 0, w: 99, h: 99 } };
    const out = Object.entries(all).map(([id, object]) => renderToStaticMarkup(<ObjectView id={id} object={object} dark={false} address={ADDRESS} editing={false} from={all.a} to={all.b} />)).join('');
    for (const id of Object.keys(all)) assert.ok(out.includes(`data-id="${id}"`), id);
    assert.match(out, /aria-label="cylinder: БД"/);
    assert.match(out, /src="\/api\/canvas\/image\?project=p&amp;board=b&amp;name=ab\.png" alt="фото"/);
  });

  it('список досок: ссылка на доску и причина у нечитаемой', () => {
    const none = (): void => undefined;
    // Настоящие адреса поставки в их порядке: ссылка берёт первый подходящий.
    const shipped = parse(readFileSync('src/builtin/routes.yml', 'utf8')) as { routes: readonly { id: string; path: string; target: { screen: string } }[] };
    const table = shipped.routes.map(({ id, path, target }) => ({ id, path, target: { kind: 'screen', id: target.screen } }));
    bindRouterKernel({ routes: { get: () => ({ table }) } } as unknown as Context);
    const out = renderToStaticMarkup(
      <ProjectBoards project={{ key: 'k', path: '/work', boards: [{ board: 'arch', title: 'Архитектура', objects: 3, changed_ms: 1 }, { board: 'bad', title: 'bad', error: 'board.yml: YAML не разобран' }] }} navigate={none} onCreate={none} onRename={none} onDelete={none} />,
    );
    assert.match(out, /href="\/canvas\/k\/arch"[^>]*>Архитектура/);
    assert.equal(hrefForTarget({ kind: 'screen', id: 'screen-canvas' }), '/canvas');
    assert.match(out, /3 objects/);
    assert.match(out, /role="alert">board\.yml: YAML не разобран/);
    assert.equal(typeof BUILTIN_SCREENS['screen-canvas'], 'function');
  });
});
