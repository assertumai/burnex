import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { graphLevels, JobList, matrixFrames } from '../src/components/JobGraph';
import type { GraphNode } from '../src/api';

/** Рамка экземпляров матрицы в графе работ: чистая `matrixFrames` по раскладке узлов. */

function node(id: string, column: number, row: number, matrix?: string): GraphNode {
  return {
    id,
    column,
    row,
    needs: [],
    on: 'success',
    conditional: false,
    blockedBy: [],
    ...(matrix === undefined ? {} : { matrix }),
  };
}

describe('JobGraph: рамка матрицы', () => {
  it('обводит экземпляры, стоящие в одной колонке подряд', () => {
    const frames = matrixFrames([
      node('plan', 0, 0),
      node('translate-en', 1, 0, 'translate'),
      node('translate-ru', 1, 1, 'translate'),
      node('translate-es', 1, 2, 'translate'),
      node('package', 2, 0),
    ]);
    assert.deepEqual(frames, [{ name: 'translate', column: 1, firstRow: 0, lastRow: 2, count: 3 }]);
  });

  it('не рисует рамку, когда экземпляры разошлись по колонкам или между ними чужой узел', () => {
    assert.deepEqual(
      matrixFrames([node('a-en', 0, 0, 'a'), node('a-ru', 1, 0, 'a')]),
      [],
    );
    assert.deepEqual(
      matrixFrames([node('a-en', 0, 0, 'a'), node('other', 0, 1), node('a-ru', 0, 2, 'a')]),
      [],
    );
  });
});

describe('JobGraph: список уровней на узком окне', () => {
  const nodes = [node('publish', 2, 0), node('lint', 1, 1), node('test', 1, 0), node('prep', 0, 0)];

  it('уровни идут сверху вниз по колонкам раскладки, работы уровня — по строкам', () => {
    assert.deepEqual(
      graphLevels(nodes).map((level) => level.map((entry) => entry.id)),
      [['prep'], ['test', 'lint'], ['publish']],
    );
  });

  it('работа — кнопка с состоянием и подписью; выбранная отмечена нажатой', () => {
    const html = renderToStaticMarkup(
      <JobList
        graph={{ nodes, edges: [], columns: 3 }}
        selected="test"
        onSelect={() => undefined}
        subtitle={(entry) => (entry.id === 'test' ? 'failed' : undefined)}
        tone={(entry) => (entry.id === 'test' ? 'failed' : undefined)}
      />,
    );
    assert.match(html, /aria-label="Job test, failed"[^>]*aria-pressed="true"|aria-pressed="true"[^>]*aria-label="Job test, failed"/);
    assert.equal((html.match(/class="graph-list-level"/g) ?? []).length, 3);
    assert.doesNotMatch(html, /<svg[^>]*aria-label="Job graph"/);
  });
});
