import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import type { BacklogItemView, BacklogOverview, BacklogProjectView } from '../src/api';
import { BacklogStatusBadge, backlogStatusLabel, draftErrors, slugFromTitle, type NewItemDraft } from '../src/components/BacklogNewItem';
import { Backlog } from '../src/pages/Backlog';
import { Scrum } from '../src/pages/Scrum';
import { bindRouterKernel } from '../src/router';

/**
 * Экраны «Backlog» и «Board» после перехода на общие примитивы: состояния
 * загрузки и пустоты, кнопка «New item» в шапке, статус бейджем и проверка
 * формы нового пункта до отправки.
 */

bindRouterKernel({ routes: { get: () => ({ table: [] }) } } as unknown as Context);

function item(slug: string, overrides: Partial<BacklogItemView> = {}): BacklogItemView {
  return {
    slug,
    status: 'todo',
    title: `Title of ${slug}`,
    why: 'why',
    doneWhen: 'done',
    group: '',
    track: '',
    needs: [],
    sourceFile: 'backlog.md',
    ...overrides,
  };
}

function project(items: readonly BacklogItemView[], key = 'proj'): BacklogProjectView {
  return {
    projectKey: key,
    projectPath: `/work/${key}`,
    items,
    failures: [],
    columns: [{ id: 'todo' }, { id: 'in_progress' }, { id: 'done' }],
    lock: { state: 'free' },
  };
}

function overview(projects: readonly BacklogProjectView[]): BacklogOverview {
  return { projects, generatedAt: '2026-11-01T12:00:00.000Z' };
}

const DRAFT: NewItemDraft = { title: 'Add login', slug: 'add-login', why: 'w', done_when: 'd', group: '', track: '', status: 'todo' };

describe('ui-backlog: форма нового пункта', () => {
  it('слаг выводится из заголовка латиницей, не длиннее пяти слов', () => {
    assert.equal(slugFromTitle('Add a Login page!'), 'add-a-login-page');
    assert.equal(slugFromTitle('One two three four five six'), 'one-two-three-four-five');
    assert.equal(slugFromTitle('Страница входа'), '', 'без латиницы слаг остаётся человеку');
  });

  it('годная форма — без отказов', () => {
    assert.deepEqual(draftErrors(DRAFT), {});
  });

  it('пустые обязательные поля и негодный слаг названы по полю', () => {
    const errors = draftErrors({ ...DRAFT, title: ' ', slug: 'Not Slug', why: '', done_when: '', track: 'two words' });
    assert.deepEqual(Object.keys(errors).sort(), ['done_when', 'slug', 'title', 'track', 'why']);
  });
});

describe('ui-backlog: статус бейджем', () => {
  it('слова очереди вместо слов файла', () => {
    assert.equal(backlogStatusLabel('todo'), 'To do');
    assert.equal(backlogStatusLabel('postponed'), 'Postponed');
    assert.equal(backlogStatusLabel('custom'), 'custom');
  });

  it('бейдж несёт вид состояния, незнакомый статус — нейтральный', () => {
    assert.match(renderToStaticMarkup(<BacklogStatusBadge status="failed" />), /failed/);
    assert.match(renderToStaticMarkup(<BacklogStatusBadge status="custom" />), />custom</);
  });
});

describe('ui-backlog: экран «Backlog»', () => {
  it('до первого снимка — загрузка, не пустота', () => {
    const html = renderToStaticMarkup(<Backlog backlog={undefined} navigate={() => {}} />);
    assert.match(html, /Loading…/);
    assert.doesNotMatch(html, /No backlog yet/);
  });

  it('без проектов — пустое состояние с командой backlog add', () => {
    const html = renderToStaticMarkup(<Backlog backlog={overview([])} navigate={() => {}} />);
    assert.match(html, /No backlog yet/);
    assert.match(html, /<code>burnex backlog add/);
  });

  it('в шапке — главная кнопка New item; в строке заголовок первым, слаг под ним', () => {
    const html = renderToStaticMarkup(<Backlog backlog={overview([project([item('add-login')])])} navigate={() => {}} />);
    assert.match(html, /sc-button--primary[^>]*>.*New item/);
    assert.ok(html.indexOf('Title of add-login') < html.indexOf('class="backlog-slug"'));
    assert.match(html, />To do</);
  });

  it('проект без пунктов — компактная пустота с предложением завести пункт', () => {
    const html = renderToStaticMarkup(<Backlog backlog={overview([project([])])} navigate={() => {}} />);
    assert.match(html, /sc-empty--compact/);
  });

  it('один проект — без лишнего выбора проекта', () => {
    const html = renderToStaticMarkup(<Backlog backlog={overview([project([item('a')])])} navigate={() => {}} />);
    assert.doesNotMatch(html, /All projects/);
  });
});

describe('ui-backlog: доска «Board»', () => {
  it('до первого снимка — загрузка', () => {
    const html = renderToStaticMarkup(<Scrum backlog={undefined} navigate={() => {}} />);
    assert.match(html, /Board/);
    assert.doesNotMatch(html, /scrum-board/);
  });

  it('карточка: заголовок, слаг; в шапке New item; у колонки — число карточек', () => {
    const html = renderToStaticMarkup(<Scrum backlog={overview([project([item('a'), item('b')])])} navigate={() => {}} />);
    assert.match(html, /class="scrum-card-title"[^>]*>Title of a</);
    assert.match(html, /class="scrum-card-slug"[^>]*>a</);
    assert.match(html, /New item/);
    assert.match(html, /class="scrum-column-count"[^>]*>2</);
  });
});
