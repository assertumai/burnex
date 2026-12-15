import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { frameLabel, geometry, JobGraph, loopFrames } from '../src/components/JobGraph';
import type { GraphLoop, GraphNode, JobGraph as Graph } from '../src/api';

/**
 * Рамка цикла по группе работ на графе — и на странице прогона, и на экране
 * «Pipelines»: участники обведены, в шапке имя цикла и предел, обратное ребро
 * ведёт от последнего участника к первому.
 */

const LOOP: GraphLoop = { id: 'review-fix', iterations: 0, maxIterations: 2, status: 'pending' };

function node(id: string, column: number, row = 0, loop?: GraphLoop): GraphNode {
  return {
    id,
    column,
    row,
    needs: [],
    on: 'success',
    conditional: false,
    blockedBy: [],
    ...(loop === undefined ? {} : { loop }),
  };
}

function graph(nodes: readonly GraphNode[]): Graph {
  return { nodes, edges: [], columns: Math.max(...nodes.map((item) => item.column)) + 1 };
}

describe('ui-graph-loop-frame: рамка цикла', () => {
  it('обводит участников одной рамкой с именем цикла и пределом', () => {
    const html = renderToStaticMarkup(
      <JobGraph graph={graph([node('implement', 0), node('review', 1, 0, LOOP), node('fix', 2, 0, LOOP), node('verify', 3)])} />,
    );

    assert.equal(html.match(/class="loop-frame/g)?.length, 1);
    assert.match(html, /class="loop-frame status-pending"/);
    assert.match(html, />↻ review-fix · max 2</);
    assert.match(html, /loop review-fix: review → fix, up to 2 passes/);
    assert.match(html, /class="loop-back"[^>]*marker-end="url\(#loop-arrow\)"/);
  });

  it('охват рамки — от первого до последнего участника, не задевая соседей вне цикла', () => {
    const g = geometry(46, true);
    const [frame] = loopFrames([node('implement', 0), node('review', 1, 0, LOOP), node('fix', 2, 0, LOOP), node('verify', 3)], g);

    assert.ok(frame);
    assert.deepEqual(frame.members, ['review', 'fix']);
    // Колонка 1 начинается с left + 240, рамка — на поле левее; правый край — за узлом колонки 2.
    assert.equal(frame.x, g.left + 240 - 8);
    assert.equal(frame.width, 240 + 168 + 16);
    assert.ok(frame.x > g.left + 168, 'рамка не заходит на узел implement');
    assert.ok(frame.x + frame.width < g.left + 3 * 240, 'рамка не заходит на узел verify');
    assert.ok(frame.y >= 0, 'шапка рамки помещается в рисунок');
  });

  it('обратное ребро идёт от последнего участника к первому', () => {
    const g = geometry(46, true);
    const [frame] = loopFrames([node('fix', 2, 0, LOOP), node('review', 1, 0, LOOP)], g);

    assert.ok(frame);
    const start = Number(/^M (\d+)/.exec(frame.back)?.[1]);
    const end = Number(/ (\d+) \d+$/.exec(frame.back)?.[1]);
    assert.ok(start > end, `ребро идёт справа налево: ${frame.back}`);
  });

  it('у каждого цикла своя рамка; исчерпанный цикл — цветом отказа', () => {
    const done: GraphLoop = { id: 'polish', iterations: 3, maxIterations: 3, status: 'failed', verdict: 'exhausted' };
    const html = renderToStaticMarkup(
      <JobGraph graph={graph([node('review', 0, 0, LOOP), node('fix', 1, 0, LOOP), node('polish', 2, 0, done)])} />,
    );

    assert.equal(html.match(/class="loop-frame/g)?.length, 2);
    assert.match(html, /class="loop-frame status-failed failed"/);
    assert.equal(frameLabel({ id: 'polish', maxIterations: 3 }), '↻ polish · max 3');
  });

  it('граф без циклов — без рамок, стрелки и прежних размеров', () => {
    const html = renderToStaticMarkup(<JobGraph graph={graph([node('a', 0), node('b', 1)])} />);

    assert.doesNotMatch(html, /loop-frame|loop-arrow/);
    // Две колонки без циклов: 8 + 240 + 168 + 8 = 424 по ширине, 8 + 46 + 8 = 62 по высоте.
    assert.match(html, /<svg width="424" height="62"/);
  });
});
