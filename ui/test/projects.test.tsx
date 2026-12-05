import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { ProjectsOverview } from '../src/api';
import { AddByPath, ProjectsBody, projectFolder, runIdStartedAt } from '../src/pages/Projects';

/**
 * Экран «Projects»: реестр проектов витрины — имя папки строкой, путь под
 * ним приглушённо, число прогонов и давность последнего, удаление значком с
 * подтверждением. Пустой реестр — состояние с одним действием.
 */

function overview(extra: Partial<ProjectsOverview> = {}): ProjectsOverview {
  return {
    registered: true,
    generatedAt: '2026-12-04T22:00:00Z',
    projects: [
      { key: 'af869651b210', path: '/work/shop', exists: true, runs: 3, latestRun: '2026-12-04T21-53-23Z-066136' },
      { key: 'bb0000000000', path: '/work/gone', exists: false, runs: 0 },
    ],
    ...extra,
  };
}

const noop = (): void => {};

const KNOWN = { key: 'cc0000000000', path: '/work/p1', exists: true, runs: 2, latestRun: '2026-12-05T01-20-15Z-fe366f' };

describe('ui-projects: экран реестра', () => {
  it('проект назван папкой; ключ реестра на экран не выводится', () => {
    const markup = renderToStaticMarkup(<ProjectsBody overview={overview()} busy={false} onPick={noop} onAddKnown={noop} onRemove={noop} />);
    assert.match(markup, /class="projects-name">shop</);
    assert.match(markup, /class="sc-truncate sc-mono projects-path">\/work\/shop</);
    assert.doesNotMatch(markup, /af869651b210/);
    assert.match(markup, /<td class="sc-table-cell sc-table-numeric" data-label="Runs">3<\/td>/);
    assert.match(markup, /<time dateTime="2026-12-04T21:53:23Z"/);
  });

  it('пропавшая папка помечена словом, удаление — кнопкой-значком с именем', () => {
    const markup = renderToStaticMarkup(<ProjectsBody overview={overview()} busy={false} onPick={noop} onAddKnown={noop} onRemove={noop} />);
    assert.match(markup, /Folder missing/);
    assert.match(markup, /aria-label="Remove gone"/);
    assert.doesNotMatch(markup, /title=/);
  });

  it('ни добавленных, ни известных — состояние с объяснением и одним действием', () => {
    const markup = renderToStaticMarkup(
      <ProjectsBody overview={overview({ projects: [], known: [], registered: false })} busy={false} onPick={noop} onAddKnown={noop} onRemove={noop} />,
    );
    assert.match(markup, /No projects yet/);
    assert.match(markup, /<code>burnex run<\/code>/);
    assert.match(markup, /sc-button--primary[^>]*>.*Choose folder…/);
    assert.doesNotMatch(markup, /<table/);
  });

  it('реестр не заведён — экран показывает проекты с прогонами, которые видят остальные экраны, с «Add»', () => {
    const markup = renderToStaticMarkup(
      <ProjectsBody
        overview={overview({ registered: false, projects: [], known: [KNOWN] })}
        busy={false}
        onPick={noop}
        onAddKnown={noop}
        onRemove={noop}
      />,
    );
    assert.doesNotMatch(markup, /No projects yet/, 'экран не противоречит Runs и Pipelines');
    assert.match(markup, /Projects with runs/);
    assert.match(markup, /class="projects-name">p1</);
    assert.match(markup, /aria-label="Add p1"/);
    assert.doesNotMatch(markup, /aria-label="Remove p1"/);
  });

  it('реестр заведён — добавленные со снятием, прочие известные тихим списком с «Add»', () => {
    const markup = renderToStaticMarkup(
      <ProjectsBody overview={overview({ known: [KNOWN] })} busy={false} onPick={noop} onAddKnown={noop} onRemove={noop} />,
    );
    assert.match(markup, /aria-label="Remove shop"/);
    assert.match(markup, /Other projects with runs/);
    assert.match(markup, /aria-label="Add p1"/);
    assert.ok(markup.indexOf('Remove shop') < markup.indexOf('Add p1'), 'добавленные — первыми');
  });

  it('добавление путём: поле с подписью для читалки и кнопка, выключенная без пути', () => {
    const markup = renderToStaticMarkup(<AddByPath busy={false} onAdd={async () => undefined} />);
    assert.match(markup, /<label class="sr-only" for="projects-add-path">Project folder path<\/label>/);
    assert.match(markup, /placeholder="\/path\/to\/your\/project"/);
    assert.match(markup, /<button[^>]*type="submit"[^>]*disabled=""[^>]*>Add path/);
  });

  it('папка — последний сегмент пути; момент прогона — из его идентификатора', () => {
    assert.equal(projectFolder('/work/shop/'), 'shop');
    assert.equal(projectFolder('C:\\work\\api'), 'api');
    assert.equal(runIdStartedAt('2026-12-04T21-53-23Z-066136'), '2026-12-04T21:53:23Z');
    assert.equal(runIdStartedAt('odd-id'), undefined);
    assert.equal(runIdStartedAt(undefined), undefined);
  });
});
