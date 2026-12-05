import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import { bindRouterKernel } from '../src/router';
import { ScheduleList } from '../src/pages/Schedule';
import { TriggerBadge } from '../src/pages/Runs';
import { BUILTIN_SCREENS } from '../src/screens/index';
import type { ScheduleOverview } from '../src/api';

/**
 * Разметка экрана «Schedule» по фикстуре ответа `GET /api/schedule`: строка
 * сервиса (фокус экрана) во всех состояниях, записи с ближайшим и последним
 * срабатыванием, пауза, действия и журнал решений; бейдж `schedule` /
 * `catch-up` в списке прогонов.
 */

// Ссылка на прогон строится по действующей таблице маршрутов — как у `home.test.tsx`.
const TABLE = [
  { id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } },
];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

const NOW = Date.parse('2026-11-01T00:00:00Z');
const ON: ScheduleOverview['service'] = { present: true, enabled: true, running: true, since: '2026-10-31T22:00:00Z', keepAwake: false, maxCatchupHours: 2 };

function overview(service: ScheduleOverview['service']): ScheduleOverview {
  return {
    generatedAt: '2026-11-01T00:00:00Z',
    service,
    recent: [
      {
        at: '2026-10-31T23:00:01Z',
        key: 'k1',
        projectKey: 'a',
        project: '/work/a',
        pipeline: '.burnex/pipelines/nightly.yml',
        entry: 1,
        cron: '0 * * * *',
        moment: '2026-10-31T23:00:00Z',
        outcome: 'skipped',
        reason: 'overlap',
        runId: '2026-10-31T22-00-00Z-busy99',
      },
    ],
    projects: [
      {
        projectKey: 'a',
        projectPath: '/work/a',
        pipelines: [
          {
            pipeline: '.burnex/pipelines/nightly.yml',
            entries: [
              {
                index: 0,
                cron: '0 4 * * *',
                timezone: 'Europe/Berlin',
                defaultTimezone: false,
                next: '2026-11-01T03:00:00.000Z',
                key: 'k0',
                paused: false,
                lastRun: {
                  runId: '2026-10-31T09-00-00Z-abc123',
                  moment: '2026-10-31T03:00:00Z',
                  catchup: true,
                  status: 'success',
                },
                lastDecision: {
                  at: '2026-10-31T09:00:01Z',
                  key: 'k0',
                  projectKey: 'a',
                  project: '/work/a',
                  pipeline: '.burnex/pipelines/nightly.yml',
                  entry: 0,
                  cron: '0 4 * * *',
                  moment: '2026-10-31T03:00:00Z',
                  outcome: 'fired',
                  runId: '2026-10-31T09-00-00Z-abc123',
                  catchup: true,
                },
              },
              {
                index: 1,
                cron: '0 * * * *',
                timezone: 'Asia/Tokyo',
                defaultTimezone: true,
                next: '2026-11-01T01:00:00.000Z',
                key: 'k1',
                paused: true,
                lastDecision: {
                  at: '2026-10-31T23:00:01Z',
                  key: 'k1',
                  projectKey: 'a',
                  project: '/work/a',
                  pipeline: '.burnex/pipelines/nightly.yml',
                  entry: 1,
                  cron: '0 * * * *',
                  moment: '2026-10-31T23:00:00Z',
                  outcome: 'skipped',
                  reason: 'overlap',
                  runId: '2026-10-31T22-00-00Z-busy99',
                },
              },
              {
                index: 2,
                cron: '0 0 30 2 *',
                timezone: 'Asia/Tokyo',
                defaultTimezone: true,
                paused: false,
                error: 'Запись расписания 2: расписание невыполнимо — такой день в этом месяце не наступает',
              },
            ],
          },
        ],
        pipelineErrors: [
          {
            pipeline: '.burnex/pipelines/broken.yml',
            error: 'jobs: ожидался объект',
            errorFile: '.burnex/jobs/shared.yml',
            errorAt: 'jobs.build',
            errorHint: 'Опишите работу словарём с ключом steps',
          },
        ],
      },
      { projectKey: 'b', projectPath: '/work/b', error: 'Не удалось загрузить плагин', pipelines: [], pipelineErrors: [] },
    ],
  };
}

describe('Schedule: строка сервиса', () => {
  it('включён и демон работает: «Schedules are on», с какого мига, окно догона, выключатель', () => {
    const html = renderToStaticMarkup(<ScheduleList overview={overview(ON)} now={NOW} onService={() => undefined} />);
    assert.ok(html.includes('Schedules are on'));
    assert.ok(html.includes('They fire only while the daemon is running — it is running since'));
    assert.ok(html.includes('2h ago'), 'с какого мига — относительным временем');
    assert.ok(html.includes('caught up within 2 h'));
    assert.ok(html.includes('role="switch"'));
  });

  it('выключен: фокус — кнопка включения, ближайшие моменты приглушены', () => {
    const html = renderToStaticMarkup(
      <ScheduleList overview={overview({ ...ON, enabled: false })} now={NOW} onService={() => undefined} />,
    );
    assert.ok(html.includes('Schedules are off'));
    assert.ok(html.includes('Turn on schedules'));
    assert.ok(html.includes('schedule-next--off'));
  });

  it('сервис не работает в этом процессе: честная фраза и никакого выключателя', () => {
    const html = renderToStaticMarkup(
      <ScheduleList overview={overview({ ...ON, running: false })} now={NOW} onService={() => undefined} />,
    );
    assert.ok(html.includes('Schedules do not fire here'));
    assert.ok(!html.includes('role="switch"'));
    assert.ok(!html.includes('Turn on schedules'));
  });

  it('прежняя форма ответа без сервиса читается', () => {
    const html = renderToStaticMarkup(<ScheduleList overview={overview({ present: false })} now={NOW} />);
    assert.ok(html.includes('nothing fires them here'));
  });
});

describe('Schedule: записи', () => {
  const html = renderToStaticMarkup(
    <ScheduleList overview={overview(ON)} now={NOW} onRun={() => undefined} onPause={() => undefined} />,
  );

  it('три колонки: пайплайн с приглушёнными выражением и поясом, ближайший, последний', () => {
    for (const column of ['Pipeline', 'Next', 'Last']) assert.ok(html.includes(`<th>${column}</th>`), column);
    assert.ok(html.includes('nightly.yml'));
    assert.ok(html.includes('0 4 * * * · Europe/Berlin'));
    assert.ok(html.includes('Asia/Tokyo (machine)'), 'пояс машины назван');
  });

  it('ближайший момент — относительно и точно', () => {
    assert.ok(html.includes('in 3h'));
    assert.ok(html.includes('dateTime="2026-11-01T03:00:00.000Z"'));
  });

  it('последний запуск: статус прогона, ссылка, догон; пропуск — с причиной и мешающим прогоном', () => {
    assert.ok(html.includes('Succeeded'));
    assert.ok(html.includes('abc123'));
    assert.ok(html.includes('catch-up'));
    assert.ok(html.includes('Skipped'));
    assert.ok(html.includes('previous run still running'));
    assert.ok(html.includes('busy99'));
  });

  it('пауза: бейдж и кнопка Resume; активная запись — Pause', () => {
    assert.ok(html.includes('>Paused<'));
    assert.ok(html.includes('aria-label="Resume .burnex/pipelines/nightly.yml entry 1"'));
    assert.ok(html.includes('aria-label="Pause .burnex/pipelines/nightly.yml entry 0"'));
  });

  it('запись с ошибкой — словами линта и без паузы; пайплайн и проект с ошибкой — строками ошибки', () => {
    assert.ok(html.includes('расписание невыполнимо'));
    assert.ok(!html.includes('entry 2"'), 'у записи без ключа нет кнопки паузы');
    assert.ok(html.includes('jobs: ожидался объект'));
    assert.ok(html.includes('.burnex/jobs/shared.yml'));
    assert.ok(html.includes('Опишите работу словарём с ключом steps'));
    assert.ok(html.includes('Не удалось загрузить плагин'));
  });

  it('Run now у каждой записи называет свой пайплайн; полей правки выражения нет', () => {
    assert.equal(html.split('aria-label="Run .burnex/pipelines/nightly.yml now"').length - 1, 3);
    for (const tag of ['<input', '<form', '<textarea', '<select']) assert.ok(!html.includes(tag), tag);
  });

  it('без обработчиков экран только показывает', () => {
    const readOnly = renderToStaticMarkup(<ScheduleList overview={overview(ON)} now={NOW} />);
    assert.ok(!readOnly.includes('<button'));
  });

  it('журнал решений свёрнут и называет причину', () => {
    assert.ok(html.includes('<details class="schedule-activity">'));
    assert.ok(html.includes('Recent activity (1)'));
    assert.ok(html.includes('Skipped: previous run still running'));
  });

  it('пустой ответ — пояснение, а не пустая страница', () => {
    const empty = renderToStaticMarkup(<ScheduleList overview={{ projects: [], service: ON, generatedAt: '' }} now={NOW} />);
    assert.ok(empty.includes('No schedules yet'));
  });

  it('экран зарегистрирован в таблице встроенных', () => {
    assert.equal(typeof BUILTIN_SCREENS['screen-schedule'], 'function');
  });
});

describe('Runs: бейдж прогона по расписанию', () => {
  const trigger = { entry: 0, cron: '0 4 * * *', moment: '2026-10-31T03:00:00Z' };

  it('schedule при догоне false, catch-up при true, момент расписания — в подсказке', () => {
    const onTime = renderToStaticMarkup(<TriggerBadge trigger={{ ...trigger, catchup: false }} />);
    assert.ok(onTime.includes('>schedule<'));
    assert.ok(onTime.includes('scheduled for'));

    const late = renderToStaticMarkup(<TriggerBadge trigger={{ ...trigger, catchup: true }} />);
    assert.ok(late.includes('>catch-up<'));
  });

  it('без trigger бейджа нет', () => {
    assert.equal(renderToStaticMarkup(<TriggerBadge trigger={undefined} />), '');
  });
});
