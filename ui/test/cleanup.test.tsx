import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import { Cleanup, FilesPreview, RecordsPreview } from '../src/pages/Cleanup';
import type { RunSelection, UsageRecordSelection } from '../src/api';

/**
 * Разметка экрана «Cleanup»: два раздела со своими полями, показ отбора до
 * подтверждения — число, объём, судьба статистики — и отдельное действие для
 * снятия статистики.
 */

const SELECTION: RunSelection = {
  count: 2,
  totalBytes: 3 * 1024 * 1024,
  uncheckedCount: 0,
  runs: [
    { address: 'p1/2026-11-01T08-00-00Z-aaaaaa', sizeBytes: 2 * 1024 * 1024, ageMs: 86_400_000, endedAt: '2026-11-01T08:00:00Z', unreadable: false, hasUsageRecord: true },
    { address: 'p1/2026-11-02T08-00-00Z-bbbbbb', sizeBytes: 1024 * 1024, ageMs: 3_600_000, unreadable: true, hasUsageRecord: false },
  ],
};

function files(selection: RunSelection = SELECTION): string {
  return renderToStaticMarkup(
    <FilesPreview selection={selection} busy={false} onDelete={() => undefined} onDeleteWithStats={() => undefined} onClear={() => undefined} />,
  );
}

describe('Cleanup: разделы и поля', () => {
  it('поля срока и проекта у каждого раздела свои, подпись ведёт к своему полю', () => {
    const html = renderToStaticMarkup(<Cleanup overview={undefined} />);

    for (const id of ['files-cleanup-age', 'stats-cleanup-age', 'files-cleanup-project', 'stats-cleanup-project']) {
      assert.equal(html.split(`id="${id}"`).length - 1, 1, id);
      assert.ok(html.includes(`for="${id}"`), `подпись ${id}`);
    }
    assert.ok(html.includes('Run files'));
    assert.ok(html.includes('Usage records'));
  });

  it('правило сложения признаков названо в подписи каждого раздела', () => {
    const html = renderToStaticMarkup(<Cleanup overview={undefined} />);

    assert.ok(html.includes('Outcomes combine with “or”; an age narrows them'));
    assert.ok(html.includes('narrow the selection together'));
  });

  it('без условий показ отбора недоступен, и причина названа словами', () => {
    const html = renderToStaticMarkup(<Cleanup overview={undefined} />);

    assert.match(html, /<button[^>]*disabled=""[^>]*>(?:<svg[^>]*>.*?<\/svg>)?Preview selection<\/button>/);
    assert.ok(html.includes('would delete everything'));
  });
});

describe('Cleanup: показ отбора файлов', () => {
  it('называет число прогонов, объём и что статистика останется', () => {
    const html = files();

    assert.ok(html.includes('2 runs · 3.0 MB'));
    assert.ok(html.includes('1 usage record in history'));
    assert.ok(html.includes('stays'));
    assert.ok(html.includes('Delete 2 runs · free 3.0 MB'));
  });

  it('прогон без записи в хранилище отличим от прогона со статистикой', () => {
    const html = files();

    assert.ok(html.includes('data-usage-record="yes"'));
    assert.ok(html.includes('data-usage-record="no"'));
    assert.ok(html.includes('no record'));
    assert.ok(html.includes('unreadable'));
  });

  it('снятие статистики — отдельная кнопка, а не галочка при обычном удалении', () => {
    const html = files();

    assert.ok(html.includes('Delete files and statistics…'));
    assert.doesNotMatch(html, /type="checkbox"/);
  });

  it('пустой отбор говорит, что ничего не удалено, и кнопок удаления нет', () => {
    const html = files({ count: 0, totalBytes: 0, uncheckedCount: 0, runs: [] });

    assert.ok(html.includes('No run matches the conditions'));
    assert.ok(!html.includes('Delete files and statistics'));
  });

  it('непроверенные прогоны названы числом', () => {
    assert.ok(files({ ...SELECTION, uncheckedCount: 3 }).includes('3 more run(s) are not listed'));
  });
});

describe('Cleanup: показ отбора записей', () => {
  const RECORDS: UsageRecordSelection = {
    count: 1,
    records: [{ address: 'p1/2026-11-01T08-00-00Z-cccccc', ageMs: 86_400_000, endedAt: '2026-11-01T08:00:00Z', status: 'failed' }],
  };

  it('число записей, статус бейджем и действие удаления', () => {
    const html = renderToStaticMarkup(<RecordsPreview selection={RECORDS} busy={false} onRemove={() => undefined} onClear={() => undefined} />);

    assert.ok(html.includes('1 usage record'));
    assert.ok(html.includes('data-status="failed"'));
    assert.ok(html.includes('Remove 1 usage record'));
  });
});
