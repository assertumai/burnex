import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import {
  Button,
  Checkbox,
  ConfirmDialog,
  DescriptionList,
  EmptyState,
  ErrorState,
  Field,
  Input,
  LoadingState,
  Page,
  SaveBar,
  Section,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Textarea,
  Truncate,
  CountBadge,
  dismissToast,
  Kbd,
  STATUS_KINDS,
  STATUS_LABEL,
  StatusBadge,
  StatusIcon,
  statusKind,
  statusLabel,
  toast,
  Toaster,
  Tooltip,
} from '@burnex/ui';
// Хранилище плашек — внутренность примитива: наружу `@burnex/ui` отдаёт только `toast`, `dismissToast` и `Toaster`.
import { getToasts, TOAST_LIMIT } from '../src/ui/toast';

/**
 * Примитивы `@burnex/ui`, на которых стоит язык витрины (`ui-dashboard`,
 * «Единый язык состояния», «Сообщения и подтверждения»): бейдж состояния,
 * кнопки трёх ролей, плашки-сообщения, окно подтверждения, счётчик, подсказка.
 * Логика — чистыми функциями, разметка — статическим рендером.
 */

describe('ui: язык состояния', () => {
  it('статус журнала сводится к одному из состояний; незнакомое слово — unknown, а не чужой цвет', () => {
    assert.equal(statusKind('running'), 'running');
    assert.equal(statusKind('awaiting'), 'waiting');
    assert.equal(statusKind('success'), 'success');
    assert.equal(statusKind('done'), 'success');
    assert.equal(statusKind('failed'), 'failed');
    assert.equal(statusKind('budget_exceeded'), 'failed');
    assert.equal(statusKind('interrupted'), 'canceled');
    assert.equal(statusKind('skipped'), 'skipped');
    assert.equal(statusKind('pending'), 'queued');
    assert.equal(statusKind('blocked'), 'blocked');
    assert.equal(statusKind('что-то-новое'), 'unknown');
    assert.equal(statusKind(undefined), 'unknown');
  });

  it('слово состояния — из одного словаря; уточнённый статус называется точнее, незнакомый — своим словом', () => {
    assert.equal(statusLabel('running'), 'Running');
    assert.equal(statusLabel('waiting'), 'Needs input');
    assert.equal(statusLabel('budget_exceeded'), 'Budget exceeded');
    assert.equal(statusLabel('abandoned'), 'Interrupted');
    assert.equal(statusLabel('custom_state'), 'custom_state');
    assert.equal(statusLabel(undefined), 'Unknown');
    // У каждого состояния есть слово, и слова не повторяются: синонимов между состояниями нет.
    assert.equal(new Set(STATUS_KINDS.map((kind) => STATUS_LABEL[kind])).size, STATUS_KINDS.length);
  });

  it('бейдж несёт значок, слово и состояние — цвет не единственный носитель смысла', () => {
    const markup = renderToStaticMarkup(<StatusBadge status="failed" />);
    assert.match(markup, /class="sc-status sc-status--failed" data-status="failed"/);
    assert.match(markup, /<svg class="sc-status-icon sc-status-icon--failed"[^>]*aria-hidden="true"/);
    assert.match(markup, /<span class="sc-status-label">Failed<\/span>/);
  });

  it('у каждого состояния свой значок: формы различимы и без цвета', () => {
    const glyphs = STATUS_KINDS.map((kind) => renderToStaticMarkup(<StatusIcon kind={kind} />).replace(/sc-status-icon--\w+/, ''));
    assert.equal(new Set(glyphs).size, STATUS_KINDS.length);
  });

  it('состояние можно назвать явно, а слово — заменить, не меняя значка', () => {
    const markup = renderToStaticMarkup(<StatusBadge kind="waiting" label="Needs input · 6m" size="sm" plain />);
    assert.match(markup, /sc-status--waiting sc-status--sm sc-status--plain/);
    assert.match(markup, /Needs input · 6m/);
    assert.match(renderToStaticMarkup(<StatusBadge kind="waiting" />), />Needs input</);
  });

  it('значок без слова рядом называется сам', () => {
    assert.match(renderToStaticMarkup(<StatusIcon kind="success" label="Succeeded" />), /role="img" aria-label="Succeeded"/);
  });
});

describe('ui: кнопки трёх ролей', () => {
  it('главное, обычное и опасное действие различаются вариантом', () => {
    assert.match(renderToStaticMarkup(<Button variant="primary">Run</Button>), /sc-button--primary/);
    assert.match(renderToStaticMarkup(<Button variant="secondary">Cancel</Button>), /sc-button--secondary/);
    assert.match(renderToStaticMarkup(<Button variant="danger">Delete</Button>), /sc-button--danger/);
  });
});

describe('ui: плашки-сообщения', () => {
  afterEach(() => dismissToast());

  it('сообщение встаёт в очередь; отказ держится дольше; ключ закрывает плашку', () => {
    const first = toast({ title: 'Saved' });
    const second = toast({ title: 'Delete failed', variant: 'error' });
    assert.deepEqual(getToasts().map((record) => record.title), ['Saved', 'Delete failed']);
    assert.equal(getToasts()[0]?.variant, 'default');
    assert.ok((getToasts()[1]?.duration ?? 0) > (getToasts()[0]?.duration ?? 0));

    dismissToast(first);
    assert.deepEqual(getToasts().map((record) => record.id), [second]);
  });

  it('повтор с тем же ключом заменяет прежнее сообщение, а не встаёт рядом', () => {
    toast({ id: 'run-1', title: 'Deleting…' });
    toast({ id: 'run-1', title: 'Deleted', variant: 'success' });
    assert.deepEqual(getToasts().map((record) => [record.id, record.title, record.variant]), [['run-1', 'Deleted', 'success']]);
  });

  it('на экране не больше предела: старшие уступают место новым', () => {
    for (let index = 0; index < TOAST_LIMIT + 2; index += 1) toast({ title: `message ${index}` });
    assert.equal(getToasts().length, TOAST_LIMIT);
    assert.equal(getToasts()[0]?.title, 'message 2');
  });

  it('живая область отрисована и пустой — иначе первое сообщение программа чтения не объявит', () => {
    assert.match(renderToStaticMarkup(<Toaster />), /^<div class="sc-toaster" role="status" aria-live="polite" aria-label="Notifications"><ol class="sc-toaster-list"><\/ol><\/div>$/);

    toast({ title: 'Run deleted', description: 'deploy-site', action: { label: 'Undo', onClick: () => {} } });
    const markup = renderToStaticMarkup(<Toaster />);
    assert.match(markup, /Run deleted/);
    assert.match(markup, /deploy-site/);
    assert.match(markup, /Undo/);
    assert.match(markup, /aria-label="Dismiss"/);
  });
});

describe('ui: окно подтверждения', () => {
  it('закрытое окно не оставляет разметки', () => {
    const markup = renderToStaticMarkup(
      <ConfirmDialog open={false} onOpenChange={() => {}} title="Delete run?" confirmLabel="Delete" onConfirm={() => {}} />,
    );
    assert.equal(markup, '');
  });
});

describe('ui: счётчик, подсказка, клавиша', () => {
  it('ноль не рисуется; число читается вместе со словами о том, что посчитано', () => {
    assert.equal(renderToStaticMarkup(<CountBadge count={0} label="decisions waiting" />), '');
    const markup = renderToStaticMarkup(<CountBadge count={2} label="decisions waiting" />);
    assert.match(markup, /class="sc-count sc-count--attention"/);
    assert.equal(markup.replace(/<[^>]+>/g, ''), '2 decisions waiting');
    assert.doesNotMatch(markup, /aria-hidden/);
    assert.match(renderToStaticMarkup(<CountBadge count={250} label="pending proposals" tone="quiet" />), /sc-count--quiet">99\+/);
  });

  it('подсказка связана с элементом описанием, а не атрибутом title', () => {
    const markup = renderToStaticMarkup(
      <Tooltip content="Estimated from the price list">
        <button type="button">Est. cost</button>
      </Tooltip>,
    );
    const id = /aria-describedby="([^"]+)"/.exec(markup)?.[1];
    assert.ok(id !== undefined);
    assert.ok(markup.includes(`role="tooltip" id="${id}"`));
    assert.doesNotMatch(markup, /title=/);
  });

  it('подсказка, повторяющая имя элемента, от программы чтения скрыта', () => {
    const markup = renderToStaticMarkup(
      <Tooltip content="Preferences" decorative>
        <button type="button" aria-label="Preferences" />
      </Tooltip>,
    );
    assert.match(markup, /<span aria-hidden="true" class="sc-tooltip-bubble">Preferences<\/span>/);
    assert.doesNotMatch(markup, /aria-describedby|role="tooltip"/);
  });

  it('клавиша размечена как kbd', () => {
    assert.equal(renderToStaticMarkup(<Kbd>⌘K</Kbd>), '<kbd class="sc-kbd">⌘K</kbd>');
  });
});

describe('ui: анатомия экрана', () => {
  it('полоса экрана ограничена ступенью ширины; раздел назван своим заголовком второго уровня', () => {
    assert.match(renderToStaticMarkup(<Page width="narrow">x</Page>), /^<div class="sc-page sc-page--narrow">x<\/div>$/);
    const markup = renderToStaticMarkup(
      <Section title="Installed" count={3} description="Widgets added to projects." actions={<a href="/x">All</a>}>
        body
      </Section>,
    );
    const id = /<h2 id="([^"]+)" class="sc-section-title">/.exec(markup)?.[1];
    assert.ok(id !== undefined);
    assert.ok(markup.startsWith(`<section class="sc-section" aria-labelledby="${id}">`));
    assert.match(markup, /<span class="sc-section-count">3<\/span>/);
    assert.match(markup, /class="sc-section-description">Widgets added to projects\.</);
    assert.match(markup, /class="sc-section-actions"><a href="\/x">All<\/a>/);
    // Раздел без заголовка — просто группа: ни шапки, ни ссылки на несуществующий заголовок.
    assert.equal(renderToStaticMarkup(<Section>body</Section>), '<section class="sc-section">body</section>');
  });

  it('пары «название — значение» размечены списком определений', () => {
    const markup = renderToStaticMarkup(<DescriptionList items={[{ term: 'Version', description: '0.4.0' }]} />);
    assert.equal(markup, '<dl class="sc-dl"><div class="sc-dl-row"><dt>Version</dt><dd>0.4.0</dd></div></dl>');
  });
});

describe('ui: состояния экрана', () => {
  it('пустое состояние несёт значок, причину и одно действие; компактное — без рамки', () => {
    const markup = renderToStaticMarkup(
      <EmptyState icon="key-round" title="No secrets yet" description="Declare them in a pipeline." action={<button type="button">Add</button>} />,
    );
    assert.match(markup, /<span class="sc-empty-icon"><svg class="sc-icon"/);
    assert.match(markup, /class="sc-empty-title">No secrets yet</);
    assert.match(markup, /class="sc-empty-action"><button/);
    assert.match(renderToStaticMarkup(<EmptyState title="Nothing" size="compact" />), /class="sc-empty sc-empty--compact"/);
  });

  it('отказ загрузки объявляется и предлагает повтор; подробности — под раскрытием', () => {
    const markup = renderToStaticMarkup(
      <ErrorState title="Couldn't load secrets" description="daemon unreachable" onRetry={() => {}} details="ECONNREFUSED" />,
    );
    assert.match(markup, /^<div role="alert" class="sc-empty sc-error-state">/);
    assert.match(markup, /class="sc-empty-description">daemon unreachable</);
    assert.match(markup, /<details class="sc-error-details"><summary>Technical details<\/summary>/);
    assert.match(markup, /<button type="button" class="sc-button sc-button--secondary sc-button--sm">.*Retry<\/button>/);
    assert.match(renderToStaticMarkup(<ErrorState title="x" onRetry={() => {}} retrying />), /disabled="".*Retrying…/);
    assert.doesNotMatch(renderToStaticMarkup(<ErrorState title="x" />), /<button/);
  });

  it('загрузка — заглушки формы содержимого в живой области, слово — только программе чтения', () => {
    const markup = renderToStaticMarkup(<LoadingState label="Loading secrets…" rows={3} />);
    assert.match(markup, /^<div role="status" aria-busy="true" class="sc-loading sc-loading--list">/);
    assert.match(markup, /<span class="sc-loading-label">Loading secrets…<\/span>/);
    assert.equal(markup.match(/class="sc-loading-row"/g)?.length, 3);
    assert.match(markup, /<span aria-hidden="true" class="sc-skeleton"/);
    assert.equal(renderToStaticMarkup(<LoadingState variant="cards" rows={2} />).match(/sc-loading-card/g)?.length, 2);
    assert.equal(renderToStaticMarkup(<LoadingState variant="form" rows={2} />).match(/sc-loading-field/g)?.length, 2);
  });
});

describe('ui: формы', () => {
  it('подпись связана с полем, пояснение и отказ — описанием; поле с отказом помечено', () => {
    const markup = renderToStaticMarkup(
      <Field label="Model" help="Empty uses the backend default." error="Unknown model" required>
        <Input />
      </Field>,
    );
    const id = /<label class="sc-field-label" for="([^"]+)">/.exec(markup)?.[1];
    assert.ok(id !== undefined);
    assert.match(markup, new RegExp(`<input class="sc-input" id="${id}" aria-describedby="${id}-error ${id}-help" aria-invalid="true" aria-required="true"/>`));
    assert.match(markup, new RegExp(`<div id="${id}-error" class="sc-field-error">Unknown model</div>`));
    assert.match(markup, new RegExp(`<div id="${id}-help" class="sc-field-help">Empty uses the backend default\\.</div>`));
    assert.match(markup, /class="sc-field sc-field--invalid"/);
    assert.match(markup, /<span class="sc-field-required">required<\/span>/);
  });

  it('своё id поля сохраняется; поле без пояснения не несёт пустого описания', () => {
    const markup = renderToStaticMarkup(
      <Field label="Notes">
        <Textarea id="notes" />
      </Field>,
    );
    assert.match(markup, /<label class="sc-field-label" for="notes">/);
    assert.match(markup, /<textarea class="sc-input sc-textarea" id="notes"><\/textarea>/);
    assert.doesNotMatch(markup, /aria-describedby|aria-invalid/);
  });

  it('флажок нажимается всей строкой подписи', () => {
    const markup = renderToStaticMarkup(<Checkbox label="Connect codex" description="Adds the adapter." defaultChecked />);
    assert.match(markup, /^<label class="sc-checkbox"><input type="checkbox" class="sc-checkbox-input" checked=""\/>/);
    assert.match(markup, /class="sc-checkbox-description">Adds the adapter\.</);
  });

  it('полоса сохранения называет несохранённое словами и не даёт сохранить пустое', () => {
    const clean = renderToStaticMarkup(<SaveBar dirty={false} onSave={() => {}} onDiscard={() => {}} note="Written to config.yml" />);
    assert.match(clean, /class="sc-savebar-note">Written to config\.yml</);
    assert.equal(clean.match(/disabled=""/g)?.length, 2);
    const dirty = renderToStaticMarkup(<SaveBar dirty onSave={() => {}} />);
    assert.match(dirty, /class="sc-savebar sc-savebar--dirty"/);
    assert.match(dirty, /Unsaved changes/);
    assert.doesNotMatch(dirty, /disabled/);
    assert.match(renderToStaticMarkup(<SaveBar dirty busy onSave={() => {}} />), /disabled="">Saving…</);
    const blocked = renderToStaticMarkup(<SaveBar dirty blocked="Fix the model name" onSave={() => {}} />);
    assert.match(blocked, /class="sc-savebar-blocked">Fix the model name</);
    assert.match(blocked, /disabled="">Save changes</);
  });
});

describe('ui: таблица', () => {
  it('липкая шапка, складывание в карточки, плотность и числовые колонки — классами таблицы', () => {
    const markup = renderToStaticMarkup(
      <Table sticky stack density="compact">
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead numeric>Runs</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          <TableRow interactive>
            <TableCell>proj</TableCell>
            <TableCell numeric data-label="Runs">
              3
            </TableCell>
          </TableRow>
        </TableBody>
      </Table>,
    );
    assert.match(markup, /^<div class="sc-table-scroll sc-table-scroll--sticky"><table class="sc-table sc-table--sticky sc-table--stack sc-table--compact">/);
    assert.match(markup, /<th class="sc-table-head sc-table-numeric">Runs<\/th>/);
    assert.match(markup, /<tr class="sc-table-row sc-table-row--interactive">/);
    assert.match(markup, /<td class="sc-table-cell sc-table-numeric" data-label="Runs">3<\/td>/);
    // Без новых свойств таблица прежняя: виджеты пользователей не меняют вида.
    assert.equal(renderToStaticMarkup(<Table />), '<div class="sc-table-scroll"><table class="sc-table"></table></div>');
  });

  it('длинная строка укорочена на глаз, а в разметке целиком', () => {
    const markup = renderToStaticMarkup(<Truncate text="/very/long/path/to/project" mono />);
    assert.match(markup, /<span class="sc-truncate sc-mono">\/very\/long\/path\/to\/project<\/span>/);
    assert.match(markup, /aria-hidden="true" class="sc-tooltip-bubble">\/very\/long\/path\/to\/project</);
  });
});
