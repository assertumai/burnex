// Эталон для тестов крейта: вызывает модули собранного движка (`dist/`) и
// печатает их ответ в JSON. Вызов: node reference.mjs <корень репозитория> <действие> <JSON параметров>.
import { pathToFileURL } from 'node:url';
import { join } from 'node:path';

const [repo, action, raw] = process.argv.slice(2);
const params = JSON.parse(raw ?? '{}');
const load = (path) => import(pathToFileURL(join(repo, 'dist/src', path)).href);
const now = new Date(params.now ?? '2026-03-06T07:00:00.000Z');

async function attempt(work) {
  try {
    return { ok: await work() };
  } catch (error) {
    return { error: error.message, burnex: error.name === 'BurnexError' || error.constructor?.name === 'BurnexError' };
  }
}

const actions = {
  async pipelines() {
    const { resolveConfig } = await load('parts/pipeline/config/resolve.js');
    const { buildPipelines } = await load('parts/ui/pipelines.js');
    const { config } = resolveConfig({ cwd: params.cwd, home: params.home });
    return buildPipelines(params.runsRoot, config, { home: params.home, now });
  },
  async pipelinesMany() {
    const { resolveConfig } = await load('parts/pipeline/config/resolve.js');
    const { buildPipelines } = await load('parts/ui/pipelines.js');
    const out = [];
    for (const item of params.cases) {
      // Дом пользователя у демона один: раскрытие читает его из окружения.
      process.env.HOME = item.home;
      let config;
      try {
        config = resolveConfig({ cwd: item.cwd, home: item.home }).config;
      } catch {
        out.push(null);
        continue;
      }
      out.push(await buildPipelines(item.runsRoot, config, { home: item.home, now }));
    }
    return out;
  },
  async projects() {
    const { buildProjects } = await load('parts/ui/projects.js');
    return buildProjects(params.runsRoot, now);
  },
  async addProject() {
    const { addProject } = await load('parts/ui/projects.js');
    return attempt(() => addProject(params.runsRoot, params.path, now));
  },
  async removeProject() {
    const { removeProject } = await load('parts/ui/projects.js');
    return attempt(() => removeProject(params.runsRoot, params.key) ?? null);
  },
  async settings() {
    const { readSettings } = await load('parts/ui/settings.js');
    return attempt(() => readSettings(params.home));
  },
  async writeSettings() {
    const { writeSettings } = await load('parts/ui/settings.js');
    return attempt(() => writeSettings(params.patch, params.home));
  },
  async writePipelineAgent() {
    const { writePipelineAgent } = await load('parts/ui/pipelineAgents.js');
    return attempt(async () => (await writePipelineAgent(params.patch, params.home)) ?? null);
  },
  // Экран стратегий так, как его собирает обработчик маршрута: бэкенды из настроек, пайплайны проекта демона.
  async strategiesMany() {
    const { resolveConfig } = await load('parts/pipeline/config/resolve.js');
    const { projectPipelines } = await load('parts/ui/pipelines.js');
    const { readSettings } = await load('parts/ui/settings.js');
    const strategies = await load('parts/ui/strategies.js');
    const out = [];
    for (const item of params.cases) {
      process.env.HOME = item.home;
      try {
        const { config } = resolveConfig({ cwd: item.projectRoot, home: item.home });
        const backendNames = (await readSettings(item.home)).backends.map((backend) => backend.name);
        const { pipelines } = await projectPipelines(item.key, item.projectRoot, config, { home: item.home });
        const kind = item.kind === 'review' ? strategies.REVIEW_STRATEGY : strategies.DISCUSSION_STRATEGY;
        out.push(strategies.readStrategies(kind, { home: item.home, projectRoot: item.projectRoot, backendNames, pipelines, now }));
      } catch (error) {
        out.push({ failed: error.message });
      }
    }
    return out;
  },
  async changeStrategy() {
    const { readSettings } = await load('parts/ui/settings.js');
    const strategies = await load('parts/ui/strategies.js');
    const kind = params.kind === 'review' ? strategies.REVIEW_STRATEGY : strategies.DISCUSSION_STRATEGY;
    const roots = { home: params.home, ...(params.projectRoot == null ? {} : { projectRoot: params.projectRoot }) };
    try {
      if (params.delete !== undefined) {
        strategies.deleteStrategy(kind, params.delete.layer, params.delete.name, roots);
        return { status: 200, body: { ok: true } };
      }
      const backendNames = (await readSettings(params.home)).backends.map((backend) => backend.name);
      return { status: 200, body: { path: strategies.saveStrategy(kind, params.save, { ...roots, backendNames }) } };
    } catch (error) {
      if (error.constructor?.name !== 'BurnexError' && !(error instanceof strategies.StrategyRejected)) return { status: 500, body: { error: error.message } };
      return { status: 400, body: { error: error.message, ...(error instanceof strategies.StrategyRejected ? { rejected: true } : {}), ...(error.at === undefined ? {} : { at: error.at }) } };
    }
  },
  // Экран секретов без исхода опроса провайдеров и без их перечня: то, что читается из файлов.
  async secrets() {
    const { resolveConfig } = await load('parts/pipeline/config/resolve.js');
    const { buildSecrets } = await load('parts/ui/secrets.js');
    process.env.HOME = params.home;
    const { config } = resolveConfig({ cwd: params.cwd, home: params.home });
    const overview = await buildSecrets(params.runsRoot, config, { home: params.home, now });
    const bare = ({ status, reason, reasonAt, reasonHint, ...rest }) => rest;
    return {
      projects: overview.projects.map(({ providers, ...project }) => ({ ...project, secrets: project.secrets.map(bare), credentials: project.credentials.map(bare) })),
      generatedAt: overview.generatedAt,
    };
  },
  async graph() {
    const { layoutJobs } = await load('parts/ui/graph.js');
    return layoutJobs(params.jobs);
  },
};

const result = await actions[action]();
process.stdout.write(JSON.stringify(result ?? null), () => process.exit(0));
