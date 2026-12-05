import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { renderToStaticMarkup } from 'react-dom/server';

import type { Context } from 'cordis';

import type { BackendView, Overview, PipelineView, RunOverview, RunSnapshot } from '../src/api';
import { launchCommand, RunLaunchForm, shadowStepsText } from '../src/components/RunLaunchDialog';
import { Runs } from '../src/pages/Runs';
import { RunDetail } from '../src/pages/RunDetail';
import { bindRouterKernel } from '../src/router';
import { LaunchRejected } from '../src/api';
import {
  REMEMBERED_INPUTS_KEY,
  agentImpact,
  buildLaunchBody,
  draftFor,
  draftInputErrors,
  inputLabel,
  launchCostLine,
  looksSecret,
  readRememberedInputs,
  rememberInputs,
  initialPipeline,
  launchBlocker,
  submitLaunch,
  type LaunchDraft,
  type LaunchPayload,
} from '../src/runLaunch';
import { envOfRows, parseEnvLines } from '../src/runLaunchEnv';
import { runHref } from '../src/runTargets';

/**
 * Диалог запуска прогона (`ui-run-launch-dialog`). Щелчков в тестах витрины
 * нет, поэтому решения формы проверяются чистыми функциями (`runLaunch.ts`,
 * `runLaunchEnv.ts`), а то, что форма показывает пользователю, — статическим
 * рендером тела диалога с предвыбором.
 */

const TABLE = [{ id: 'r-run', path: '/runs/:projectKey/:runId', target: { kind: 'screen', id: 'screen-run' } }];
bindRouterKernel({ routes: { get: () => ({ table: TABLE }) } } as unknown as Context);

function step(id: string, origin: 'config' | 'pipeline' | 'job' | 'step', kind: 'agent' | 'run' = 'agent'): PipelineView['jobs'][number]['steps'][number] {
  return kind === 'run'
    ? { id, kind }
    : { id, kind, agent: 'claude', agentOrigin: { layer: origin } };
}

function pipeline(overrides: Partial<PipelineView> = {}): PipelineView {
  return {
    projectKey: 'proj',
    projectPath: '/work/proj',
    file: '.burnex/pipelines/p.yml',
    name: 'p',
    jobs: [
      {
        id: 'work',
        needs: [],
        on: 'success',
        publishesOutput: false,
        agentEntryJob: 'work',
        steps: [step('free', 'config'), step('pinned', 'step'), step('local', 'config', 'run')],
      },
    ],
    inputs: [],
    envNames: ['MODE'],
    shadow: { ready: true },
    ...overrides,
  };
}

const BACKENDS: BackendView[] = [
  backend('claude', true),
  backend('codex', true),
  backend('gemini', false),
];

function backend(name: string, available: boolean): BackendView {
  return {
    name,
    command: name,
    enabled: true,
    available,
    defaultModelSource: 'built-in',
    modelTiers: {},
    modelTierSources: {},
    modelTierEffortSources: {},
  };
}

function form(pipelines: readonly PipelineView[], preselect: Parameters<typeof RunLaunchForm>[0]['preselect'] = {}): string {
  return renderToStaticMarkup(
    <RunLaunchForm pipelines={pipelines} backends={BACKENDS} preselect={preselect} onClose={() => undefined} />,
  );
}

function draft(overrides: Partial<LaunchDraft> = {}): LaunchDraft {
  return { project: 'proj', pipeline: '.burnex/pipelines/p.yml', inputs: {}, envText: '', shadow: false, agent: '', ...overrides };
}

describe('ui-run-launch-dialog: правила строк env', () => {
  const declared = ['MODE'];
  const errorOf = (line: string, names = declared): string | undefined => parseEnvLines([line], names)[0]?.error;

  // Те же примеры, что в тесте схемы демона (test/run-launch.test.ts, ui-server.test.ts).
  it('имя: буквы, цифры, подчёркивание, без цифры в начале', () => {
    assert.equal(errorOf('MODE=fast'), undefined);
    assert.match(errorOf('bad-name=x', ['bad-name']) ?? '', /Name/);
    assert.match(errorOf('1MODE=x', ['1MODE']) ?? '', /Name/);
    assert.match(errorOf('MO-DE=x', ['MO-DE']) ?? '', /Name/);
  });

  it('значение однострочно и не длиннее 500 символов', () => {
    assert.match(errorOf('MODE=a\nb') ?? '', /single line/);
    assert.equal(errorOf(`MODE=${'x'.repeat(500)}`), undefined);
    assert.match(errorOf(`MODE=${'x'.repeat(501)}`) ?? '', /500/);
  });

  it('ключ вне объявленных — ошибка с перечнем объявленных', () => {
    assert.match(errorOf('TOKEN=x') ?? '', /TOKEN is not declared.*MODE/);
    assert.match(errorOf('TOKEN=x', []) ?? '', /no env/);
  });

  it('делит по первому «=», пустое значение допустимо, строка без «=» — ошибка', () => {
    assert.equal(parseEnvLines(['MODE=a=b'], declared)[0]?.value, 'a=b');
    assert.equal(parseEnvLines(['MODE='], declared)[0]?.value, '');
    assert.match(errorOf('MODE') ?? '', /KEY=VALUE/);
  });

  it('повтор ключа — ошибка второй строки; пустые строки пропускаются', () => {
    const rows = parseEnvLines(['MODE=a', '', 'MODE=b'], declared);
    assert.equal(rows.length, 2);
    assert.equal(rows[0]?.error, undefined);
    assert.match(rows[1]?.error ?? '', /twice/);
    assert.equal(rows[1]?.line, 2);
    assert.deepEqual(envOfRows(rows), { MODE: 'a' });
  });
});

describe('ui-run-launch-dialog: тело запроса', () => {
  it('со всеми полями: входы, env, shadow и агент', () => {
    const p = pipeline({ inputs: ['item', 'note'] });
    const body = buildLaunchBody(
      draft({ inputs: { item: 'foo', note: 'hi' }, envText: 'MODE=fast', shadow: true, agent: 'codex' }),
      p,
    );
    assert.deepEqual(body, {
      project: 'proj',
      pipeline: p.file,
      inputs: { item: 'foo', note: 'hi' },
      env: { MODE: 'fast' },
      shadow: true,
      agent: 'codex',
    });
  });

  it('пустые поля в запрос не попадают', () => {
    const p = pipeline({ inputs: ['item', 'note'] });
    const body = buildLaunchBody(draft({ inputs: { item: 'foo', note: '' } }), p);
    assert.deepEqual(body, { project: 'proj', pipeline: p.file, inputs: { item: 'foo' } });
    assert.deepEqual(buildLaunchBody(draft(), pipeline()), { project: 'proj', pipeline: pipeline().file });
  });

  it('shadow неготового пайплайна в запрос не идёт', () => {
    const p = pipeline({ shadow: { ready: false, steps: ['work.push'] } });
    assert.equal('shadow' in buildLaunchBody(draft({ shadow: true }), p), false);
    assert.match(launchBlocker(draft({ shadow: true }), p) ?? '', /shadow/);
  });

  it('ошибочная строка env блокирует запуск', () => {
    const p = pipeline();
    assert.equal(launchBlocker(draft({ envText: 'MODE=fast' }), p), undefined);
    assert.match(launchBlocker(draft({ envText: 'TOKEN=x' }), p) ?? '', /error/);
  });

  it('запуск пункта foo без других полей шлёт только inputs.item', () => {
    const p = pipeline({ inputs: ['item'] });
    const preselected = initialPipeline([p], 'foo');
    assert.equal(preselected?.file, p.file);
    const body = buildLaunchBody(draft({ inputs: { item: 'foo' } }), p);
    assert.deepEqual(body, { project: 'proj', pipeline: p.file, inputs: { item: 'foo' } });
    for (const key of ['env', 'shadow', 'agent']) assert.equal(key in body, false);
  });

  it('пункту доски предвыбирается пайплайн со входом item, а не первый по порядку', () => {
    const first = pipeline({ file: 'a.yml' });
    const withItem = pipeline({ file: 'b.yml', inputs: ['item'] });
    assert.equal(initialPipeline([first, withItem], 'foo')?.file, 'b.yml');
    assert.equal(initialPipeline([first, withItem], undefined)?.file, 'a.yml');
  });
});

describe('ui-run-launch-dialog: отправка', () => {
  const body: LaunchPayload = { project: 'proj', pipeline: 'p.yml' };

  it('202: диалог закрывается', async () => {
    const sent: LaunchPayload[] = [];
    const outcome = await submitLaunch(body, async (payload) => {
      sent.push(payload);
      return { ok: true };
    });
    assert.deepEqual(outcome, { ok: true });
    assert.deepEqual(sent, [body]);
  });

  it('400: фраза демона возвращается текстом, диалог остаётся открытым', async () => {
    const outcome = await submitLaunch(body, async () => {
      throw new Error('Request body does not match the format: agent must be a string');
    });
    assert.deepEqual(outcome, { ok: false, error: 'Request body does not match the format: agent must be a string' });
  });
});

describe('ui-run-launch-dialog: начатый прогон', () => {
  const body: LaunchPayload = { project: 'proj', pipeline: 'p.yml' };

  it('ответ демона называет прогон — исход несёт его идентификатор', async () => {
    const outcome = await submitLaunch(body, async () => ({ ok: true, runId: '20260101-000000-ab12cd' }));
    assert.deepEqual(outcome, { ok: true, runId: '20260101-000000-ab12cd' });
  });

  it('ответ без идентификатора — тоже принятие: демон не успел увидеть прогон', async () => {
    assert.deepEqual(await submitLaunch(body, async () => ({ ok: true, runId: '' })), { ok: true });
    assert.deepEqual(await submitLaunch(body, async () => undefined), { ok: true });
  });

  it('422: процесс запуска завершился раньше прогона — фраза демона остаётся в диалоге', async () => {
    const outcome = await submitLaunch(body, async () => {
      throw new Error('burnex run p.yml exited with code 1 before the run was created');
    });
    assert.deepEqual(outcome, { ok: false, error: 'burnex run p.yml exited with code 1 before the run was created' });
  });

  it('адрес страницы нового прогона строится по действующей таблице маршрутов', () => {
    assert.equal(runHref('proj', '20260101-000000-ab12cd'), '/runs/proj/20260101-000000-ab12cd');
    assert.equal(
      runHref('proj', 'r-1', { job: 'build', step: 'test' }),
      '/runs/proj/r-1?job=build&step=test',
    );
  });
});

describe('ui-run-launch-dialog: предзаполнение', () => {
  const first = pipeline({ file: 'a.yml', name: 'a', inputs: ['target'] });
  const second = pipeline({ file: 'b.yml', name: 'b', inputs: ['target', 'mode'], envNames: ['MODE'] });

  it('карточка пайплайна предвыбирает свой пайплайн, а не первый по порядку', () => {
    assert.equal(draftFor([first, second], { projectKey: 'proj', pipeline: 'b.yml' }).pipeline, 'b.yml');
  });

  it('«запустить снова» переносит входы, env, режим и агента прошлого запуска', () => {
    const made = draftFor([first, second], {
      projectKey: 'proj',
      pipeline: 'b.yml',
      inputs: { target: 'x', mode: 'fast' },
      env: { MODE: 'ci' },
      shadow: true,
      agent: 'codex',
    });
    assert.deepEqual(made, {
      project: 'proj',
      pipeline: 'b.yml',
      inputs: { target: 'x', mode: 'fast' },
      envText: 'MODE=ci',
      shadow: true,
      agent: 'codex',
    });
  });

  it('вход, которого пайплайн больше не объявляет, не переносится', () => {
    const made = draftFor([first], { projectKey: 'proj', pipeline: 'a.yml', inputs: { target: 'x', gone: 'y' } });
    assert.deepEqual(made.inputs, { target: 'x' });
  });

  it('shadow не включается у пайплайна, который к нему не готов', () => {
    const unready = pipeline({ file: 'a.yml', shadow: { ready: false, steps: ['work.pinned'] } });
    assert.equal(draftFor([unready], { projectKey: 'proj', pipeline: 'a.yml', shadow: true }).shadow, false);
  });

  it('названного пайплайна в проекте нет — форма берёт первый и не переносит на него чужие входы', () => {
    const made = draftFor([first], { projectKey: 'proj', pipeline: 'renamed.yml', inputs: { target: 'x' }, env: { A: '1' }, agent: 'codex' });
    assert.deepEqual(made, { project: 'proj', pipeline: 'a.yml', inputs: {}, envText: '', shadow: false, agent: '' });
  });

  it('смена проекта в форме сбрасывает предзаполнение прежнего', () => {
    const other = pipeline({ projectKey: 'other', projectPath: '/work/other', file: 'b.yml', inputs: ['target'] });
    const made = draftFor([first, other], { projectKey: 'proj', pipeline: 'b.yml', inputs: { target: 'x' } }, 'other');
    assert.equal(made.project, 'other');
    assert.deepEqual(made.inputs, {});
  });
});

describe('ui-run-launch-dialog: обратная связь формы', () => {
  it('причина выключенной кнопки написана словами рядом с ней и связана с кнопкой', () => {
    // Имя вне объявленных пайплайном — ошибка строки env, и запуск заблокирован.
    const html = form([pipeline()], { projectKey: 'proj', pipeline: '.burnex/pipelines/p.yml', env: { NOPE: '1' } });
    assert.match(html, /id="run-launch-blocker"[^>]*>Fix the env lines/);
    assert.match(html, /aria-describedby="run-launch-blocker"/);
    assert.match(html, /<button[^>]*run-launch-start[^>]*disabled/);
  });

  it('готовая форма кнопку не блокирует и причины не показывает', () => {
    const html = form([pipeline()]);
    assert.doesNotMatch(html, /id="run-launch-blocker"/);
    assert.doesNotMatch(html, /<button[^>]*run-launch-start[^>]*disabled/);
  });

  it('у формы есть живая область для сообщения о запуске', () => {
    assert.match(form([pipeline()]), /role="status"/);
  });

  it('предзаполненные входы стоят в полях', () => {
    const html = form([pipeline({ inputs: ['target'] })], { projectKey: 'proj', pipeline: '.burnex/pipelines/p.yml', inputs: { target: 'release-7' } });
    assert.match(html, /value="release-7"/);
  });
});

describe('ui-run-launch-dialog: что форма показывает', () => {
  it('агент: число затронутых шагов считается по слою config', () => {
    assert.deepEqual(agentImpact(pipeline()), { affected: 1, agentSteps: 2 });
    const html = form([pipeline()]);
    assert.match(html, /Applies to 1 of 2 agent steps/);
  });

  it('агент корня документа уступает флагу только под agent_policy: fallback', () => {
    const steps = [step('root', 'pipeline'), step('job', 'job'), step('free', 'config')];
    const rooted = (agentPolicy?: 'force' | 'fallback') =>
      pipeline({
        jobs: [{ ...pipeline().jobs[0]!, steps }],
        ...(agentPolicy === undefined ? {} : { agentPolicy }),
      });
    assert.deepEqual(agentImpact(rooted()), { affected: 1, agentSteps: 3 });
    assert.deepEqual(agentImpact(rooted('force')), { affected: 1, agentSteps: 3 });
    assert.deepEqual(agentImpact(rooted('fallback')), { affected: 2, agentSteps: 3 });
  });

  it('пайплайн, который выбор не меняет, получает подсказку, поле остаётся', () => {
    const pinned = pipeline({
      jobs: [{ ...pipeline().jobs[0]!, steps: [step('pinned', 'step')] }],
    });
    const html = form([pinned]);
    assert.match(html, /does not change this pipeline/);
    assert.match(html, /aria-label="Agent"/);
  });

  it('shadow выключен у неготового пайплайна, причина называет адреса шагов', () => {
    const html = form([pipeline({ shadow: { ready: false, steps: ['work.push', 'work.tag'] } })]);
    assert.match(html, /external is not declared for work\.push, work\.tag/);
    assert.match(html, /role="switch"[^>]*disabled/);
  });

  it('shadow большого пайплайна называет три шага и счёт остальных, весь перечень — в подсказке', () => {
    const steps = ['a.one', 'b.two', 'c.three', 'd.four', 'e.five'];
    assert.equal(shadowStepsText(steps), 'a.one, b.two, c.three and 2 more steps');
    const html = form([pipeline({ shadow: { ready: false, steps } })]);
    assert.match(html, /external is not declared for a\.one, b\.two, c\.three and 2 more steps/);
    assert.match(html, /title="a\.one, b\.two, c\.three, d\.four, e\.five"/);
  });

  it('shadow готового пайплайна доступен', () => {
    const html = form([pipeline()]);
    assert.doesNotMatch(html, /role="switch"[^>]*disabled/);
  });

  it('env: названы объявленные имена; у пайплайна без env — сказано, что их нет', () => {
    assert.match(form([pipeline()]), /declared: MODE/);
    assert.match(form([pipeline({ envNames: [] })]), /declares no env/);
  });

  it('предвыбор из доски: проект не выбирается, вход item получает слаг пункта', () => {
    const html = form([pipeline({ inputs: ['item'] })], {
      projectKey: 'proj',
      item: { slug: 'foo', title: 'Foo item' },
    });
    assert.doesNotMatch(html, /aria-label="Project"/);
    assert.match(html, /value="foo"/);
  });

  it('без предвыбора проект выбирается в форме', () => {
    assert.match(form([pipeline()]), /aria-label="Project"/);
  });

  it('сломанный пайплайн показан с причиной, выбрать его нельзя', () => {
    const html = form([pipeline(), pipeline({ file: 'broken.yml', name: 'broken', error: 'bad yaml' })]);
    assert.match(html, /bad yaml/);
    assert.doesNotMatch(html, /value="broken\.yml"/);
  });

  it('пайплайн выбирается одним полем, а не списком карточек: под полем — файл и число работ', () => {
    const html = form([pipeline(), pipeline({ file: '.burnex/pipelines/q.yml', name: 'q' })]);
    assert.match(html, /aria-label="Pipeline"/);
    assert.doesNotMatch(html, /type="radio"/);
    assert.match(html, /1 job · <span class="mono">\.burnex\/pipelines\/p\.yml<\/span>/);
    assert.doesNotMatch(html, /sc-combobox-input/);
  });

  it('длинный перечень пайплайнов — поле с поиском', () => {
    const many = Array.from({ length: 9 }, (_, index) => pipeline({ file: `.burnex/pipelines/p${index}.yml`, name: `p${index}` }));
    const html = form(many);
    assert.match(html, /class="sc-combobox-input"[^>]*value="p0"|value="p0"[^>]*class="sc-combobox-input"/);
  });
});

describe('ui-run-launch-dialog: бейдж shadow-прогона', () => {
  const run = (runId: string, extra: Partial<RunOverview> = {}): RunOverview => ({
    runId,
    shortId: runId,
    pipeline: 'demo',
    status: 'success',
    running: false,
    abandoned: false,
    swept: false,
    filesGone: false,
    unreadable: false,
    ...extra,
  });
  const overview: Overview = {
    generatedAt: '2026-11-01T00:00:00Z',
    projects: [{ key: 'proj', path: '/work/proj', runs: [run('r-shadow', { mode: 'shadow' }), run('r-plain')] }],
  };

  it('в списке бейдж есть у shadow-прогона и нет у обычного', () => {
    const html = renderToStaticMarkup(<Runs overview={overview} navigate={() => undefined} />);
    assert.equal(html.match(/>shadow</g)?.length, 1);
    assert.match(html, /New run/);
  });

  const snapshot = (extra: Partial<RunSnapshot> = {}): RunSnapshot => ({
    runId: 'r-1',
    projectKey: 'proj',
    pipeline: 'demo',
    status: 'success',
    jobs: [],
    graph: { nodes: [], edges: [], columns: 0 },
    swept: false,
    filesGone: false,
    ...extra,
  });
  const detail = (current: RunSnapshot): string =>
    renderToStaticMarkup(<RunDetail projectKey="proj" runId="r-1" snapshot={current} navigate={() => undefined} />);

  it('в шапке прогона — бейдж режима и агент; у обычного прогона их нет', () => {
    const shadowed = detail(snapshot({ mode: 'shadow', agentOverride: 'codex' }));
    assert.match(shadowed, />shadow</);
    assert.match(shadowed, /agent: codex/);
    const plain = detail(snapshot());
    assert.doesNotMatch(plain, />shadow</);
    assert.doesNotMatch(plain, /agent: /);
  });
});

describe('ui-run-launch-dialog: тот же запуск командой', () => {
  it('главное действие формы — «Run»; рядом — копия командой CLI', () => {
    const html = form([pipeline()]);
    assert.match(html, /sc-button--primary[^"]*run-launch-start[^>]*>.*?Run<\/button>/s);
    assert.match(html, /Copy as CLI command/);
  });

  it('команда несёт входы, env, режим и агента; значения с пробелами в кавычках', () => {
    assert.equal(
      launchCommand({
        project: 'proj',
        pipeline: '.burnex/pipelines/p.yml',
        inputs: { topic: 'кеш и очередь', n: '3' },
        env: { MODE: 'fast' },
        shadow: true,
        agent: 'codex',
      }),
      "burnex run .burnex/pipelines/p.yml --input 'topic=кеш и очередь' --input n=3 --env MODE=fast --shadow --agent codex",
    );
    assert.equal(launchCommand({ project: 'proj', pipeline: 'burnex.yml' }), 'burnex run burnex.yml');
    assert.equal(launchCommand({ project: 'proj', pipeline: 'b.yml', inputs: { q: "it's" } }), "burnex run b.yml --input 'q=it'\\''s'");
  });
});

describe('ui-run-launch-dialog: поля входов по объявлению', () => {
  const fields: NonNullable<PipelineView['inputFields']> = [
    { name: 'prompt', type: 'text', required: true, description: 'What the game is about', example: 'A cozy puzzle' },
    { name: 'languages', type: 'string', required: false, enum: ['en', 'ru'], default: 'en' },
    { name: 'levels', type: 'int', required: false, min: 1, max: 20, default: 5 },
    { name: 'skip_review', type: 'bool', required: false, default: false, description: 'Skip the gate' },
    { name: 'owner', type: 'string', required: true },
  ];
  const typed = pipeline({ inputs: fields.map((field) => field.name), inputFields: fields });
  const at = { projectKey: 'proj', pipeline: '.burnex/pipelines/p.yml' };

  it('вид поля по типу: text — многострочное, enum — выбор, int — числовое, bool — флажок', () => {
    const html = form([typed], at);
    assert.match(html, /<textarea[^>]*id="run-launch-input-prompt"[^>]*placeholder="e\.g\. A cozy puzzle"/);
    assert.match(html, /<button[^>]*role="combobox"[^>]*id="run-launch-input-languages"/);
    assert.match(html, /<input[^>]*id="run-launch-input-levels"[^>]*type="number"[^>]*min="1"[^>]*max="20"|<input[^>]*type="number"[^>]*id="run-launch-input-levels"/);
    assert.match(html, /<input[^>]*type="checkbox"[^>]*id="run-launch-input-skip_review"|<input[^>]*id="run-launch-input-skip_review"[^>]*type="checkbox"/);
  });

  it('подпись — имя по-человечески, описание — пояснением, обязательность — словом', () => {
    const html = form([typed], at);
    assert.match(html, /title="skip_review">Skip review</);
    assert.match(html, /What the game is about/);
    assert.match(html, />Prompt<\/span><span class="sc-field-required">required</);
  });

  it('обязательные первыми, умолчание помечено «default» и стоит в поле приглушённо', () => {
    const html = form([typed], at);
    assert.ok(html.indexOf('run-launch-input-owner') < html.indexOf('run-launch-input-languages'));
    assert.match(html, /<input[^>]*run-launch-default[^>]*value="5"|<input[^>]*value="5"[^>]*run-launch-default/);
    assert.match(html, />default</);
  });

  it('набранное вместо умолчания сбрасывается ссылкой', () => {
    const html = form([typed], { ...at, inputs: { levels: '9' } });
    assert.match(html, /Reset to default/);
  });

  it('больше четырёх необязательных — сворачиваются под More options', () => {
    const many = Array.from({ length: 5 }, (_, index) => ({ name: `opt_${index}`, type: 'string' as const, required: false }));
    const html = form([pipeline({ inputs: many.map((field) => field.name), inputFields: many })], at);
    assert.match(html, /<summary>More options \(<!-- -->5<!-- -->\)<\/summary>|<summary>More options \(5\)<\/summary>/);
    assert.doesNotMatch(form([typed], at), /More options/);
  });

  it('проверка до отправки: недостающее, перечень и границы — по полям', () => {
    const errors = draftInputErrors(draft({ inputs: { languages: 'fr', levels: '50' } }), typed);
    assert.deepEqual(errors, {
      prompt: 'Required',
      languages: 'Choose one of: en, ru',
      levels: 'Must be at most 20',
      owner: 'Required',
    });
    assert.deepEqual(draftInputErrors(draft({ inputs: { prompt: 'a\nb', owner: 'ann' } }), typed), {});
  });

  it('подпись — только из строчного имени; прочие имена как есть', () => {
    assert.equal(inputLabel('skip_review'), 'Skip review');
    assert.equal(inputLabel('max-retries'), 'Max retries');
    assert.equal(inputLabel('maxRetries'), 'maxRetries');
    assert.equal(inputLabel('API_URL'), 'API_URL');
  });

  it('известные сокращения — в принятом написании', () => {
    assert.equal(inputLabel('qa_rounds'), 'QA rounds');
    assert.equal(inputLabel('issue_id'), 'Issue ID');
    assert.equal(inputLabel('base_url'), 'Base URL');
    assert.equal(inputLabel('api-key'), 'API key');
    assert.equal(inputLabel('ui_theme'), 'UI theme');
    assert.equal(inputLabel('run_ci'), 'Run CI');
    assert.equal(inputLabel('i18n_locale'), 'i18n locale');
    assert.equal(inputLabel('idle_minutes'), 'Idle minutes', 'слово, лишь начинающееся с сокращения, не трогается');
  });

  it('отказ демона по полям доезжает до формы', async () => {
    const outcome = await submitLaunch({ project: 'proj', pipeline: 'p.yml' }, async () => {
      throw new LaunchRejected('Check the input: owner', { owner: 'Required' });
    });
    assert.deepEqual(outcome, { ok: false, error: 'Check the input: owner', fields: { owner: 'Required' } });
  });

  it('строка цены: объявленный бюджет и обычный прогон', () => {
    const priced = pipeline({ budget: { costUsd: 8, wallclockMs: 7_200_000 } });
    assert.equal(launchCostLine(priced, { samples: 3, durationMs: 4000, costUsd: 0.04 }), 'Budget $8.00 · 2h — usually 4s · $0.0400');
    assert.equal(launchCostLine(pipeline(), undefined), undefined);
    assert.match(form([priced], at), /run-launch-cost[^>]*>Budget \$8\.00/);
  });
});

describe('ui-run-launch-dialog: копия командой с входами', () => {
  const fields: NonNullable<PipelineView['inputFields']> = [
    { name: 'prompt', type: 'text', required: true },
    { name: 'owner', type: 'string', required: false },
  ];

  it('многострочный текст — в одинарных кавычках; ведущий @ текста удвоен, у строки — нет', () => {
    assert.equal(
      launchCommand({ project: 'proj', pipeline: 'g.yml', inputs: { prompt: "line 1\nit's", owner: '@ann' } }, fields),
      "burnex run g.yml --input 'prompt=line 1\nit'\\''s' --input owner=@ann",
    );
    assert.equal(
      launchCommand({ project: 'proj', pipeline: 'g.yml', inputs: { prompt: '@handle' } }, fields),
      'burnex run g.yml --input prompt=@@handle',
    );
  });
});

describe('ui-run-launch-dialog: память о прошлых входах', () => {
  function memory(): Pick<Storage, 'getItem' | 'setItem'> & { data: Map<string, string> } {
    const data = new Map<string, string>();
    return { data, getItem: (key) => data.get(key) ?? null, setItem: (key, value) => void data.set(key, value) };
  }
  const p = pipeline({ inputs: ['topic', 'api_token'] });

  it('запомненные входы предзаполняют форму, секретные имена не пишутся', () => {
    const storage = memory();
    rememberInputs(storage, p, { topic: 'cache', api_token: 's3cret' });
    assert.doesNotMatch(storage.data.get(REMEMBERED_INPUTS_KEY) ?? '', /s3cret/);
    assert.deepEqual(readRememberedInputs(storage, p), { topic: 'cache' });

    const made = draftFor([p], { projectKey: 'proj', pipeline: p.file }, undefined, (entry) => readRememberedInputs(storage, entry));
    assert.deepEqual(made.inputs, { topic: 'cache' });
    assert.equal(made.recalled, true);
    const html = renderToStaticMarkup(
      <RunLaunchForm pipelines={[p]} backends={BACKENDS} preselect={{ projectKey: 'proj', pipeline: p.file }} storage={storage} onClose={() => undefined} />,
    );
    assert.match(html, /Filled in from your last run/);
    assert.match(html, /value="cache"/);
  });

  it('«запустить снова» сильнее памяти браузера', () => {
    const storage = memory();
    rememberInputs(storage, p, { topic: 'cache' });
    const made = draftFor([p], { projectKey: 'proj', pipeline: p.file, inputs: { topic: 'other' } }, undefined, (entry) =>
      readRememberedInputs(storage, entry),
    );
    assert.deepEqual(made.inputs, { topic: 'other' });
    assert.equal('recalled' in made, false);
  });

  it('испорченная запись памяти не ломает форму', () => {
    const storage = memory();
    storage.setItem(REMEMBERED_INPUTS_KEY, '{oops');
    assert.equal(readRememberedInputs(storage, p), undefined);
    assert.equal(looksSecret('github_token'), true);
    assert.equal(looksSecret('topic'), false);
  });
});
