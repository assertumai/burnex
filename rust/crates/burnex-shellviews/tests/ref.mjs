// Эталон для тестов крейта: те же модули, что вызывают обработчики сервера
// Node (`dist/src/parts/ui/…`), с теми же проверками тела запроса, что в
// `screens/*/server.ts`. Вход: имя операции и JSON `{ home, projectRoot?, body? }`.
// Выход: `{ "status": <код>, "body": <тело ответа> }`.
import { pathToFileURL } from 'node:url';
import { join } from 'node:path';
import { existsSync, readFileSync } from 'node:fs';

const [dist, op, argText] = process.argv.slice(2);
const args = JSON.parse(argText);
const load = (path) => import(pathToFileURL(join(dist, 'src', path)).href);

const { z } = await import(pathToFileURL(join(dist, '..', 'node_modules', 'zod', 'index.js')).href);
const { isBurnexError } = await load('kernel/errors.js');

const options = { home: args.home, ...(args.projectRoot === undefined ? {} : { projectRoot: args.projectRoot }) };
const LayerSchema = z.union([z.literal('home'), z.literal('project')]);

function readJson(mismatch, schema) {
  if (Buffer.byteLength(args.body ?? '') > 64 * 1024) return { status: 413, body: { error: 'Request body is too large' } };
  let raw;
  try {
    raw = JSON.parse((args.body ?? '') === '' ? '{}' : args.body);
  } catch {
    return { status: 400, body: { error: 'Request body is not valid JSON' } };
  }
  const parsed = schema.safeParse(raw);
  if (!parsed.success) return { status: 400, body: { error: mismatch } };
  return { data: parsed.data };
}

function write(mismatch, schema, action) {
  const read = readJson(mismatch, schema);
  if (read.data === undefined) return read;
  try {
    action(read.data);
    return { status: 200, body: { ok: true } };
  } catch (error) {
    return { status: isBurnexError(error) ? 400 : 500, body: { error: error.message } };
  }
}

async function run() {
  switch (op) {
    case 'routes_get': {
      const { buildRouteTable, routesPayload, builtinRoutesPath } = await load('parts/ui/routesFile.js');
      let result = { table: [], entries: [], disabled: [], failures: [], navGroups: [] };
      let buildError;
      try {
        result = buildRouteTable(options);
      } catch (error) {
        if (isBurnexError(error) && error.file === builtinRoutesPath()) return { status: 500, body: { error: error.message } };
        buildError = error.message;
      }
      return {
        status: 200,
        body: {
          routes: routesPayload(result),
          navGroups: result.navGroups,
          disabled: result.disabled,
          packageFailures: result.failures,
          ...(buildError === undefined ? {} : { buildError }),
        },
      };
    }
    case 'routes_post': {
      const { RouteRowSchema, writeRouteRow } = await load('parts/ui/routesFile.js');
      const schema = z.object({ layer: LayerSchema, route: RouteRowSchema }).strict();
      return write('Request body does not match the format of a route row and layer', schema, (data) => writeRouteRow(data.layer, data.route, options));
    }
    case 'nav_post': {
      const { NavPatchSchema, writeNavPatch } = await load('parts/ui/routesFile.js');
      const schema = z.object({ layer: LayerSchema, patch: NavPatchSchema }).strict();
      return write('Request body does not match the format of a menu edit', schema, (data) => writeNavPatch(data.layer, data.patch, options));
    }
    case 'nav_reset_post': {
      const { resetNav } = await load('parts/ui/routesFile.js');
      const schema = z.object({ layer: LayerSchema }).strict();
      return write('Request body does not match the format of a menu edit', schema, (data) => resetNav(data.layer, options));
    }
    case 'dashboards_get': {
      const { buildDashboards } = await load('parts/ui/dashboardsFile.js');
      return { status: 200, body: buildDashboards(options) };
    }
    case 'dashboards_post': {
      const { DashboardDocumentSchema, writeDashboard } = await load('parts/ui/dashboardsFile.js');
      const schema = z
        .object({
          layer: LayerSchema,
          id: z.string().min(1),
          document: DashboardDocumentSchema,
          baseFingerprint: z.object({ mtimeMs: z.number(), size: z.number() }).strict().optional(),
          package: z.string().min(1).optional(),
        })
        .strict();
      return write('Request body does not match the dashboard format', schema, (data) =>
        writeDashboard(data.layer, data.id, data.document, data.baseFingerprint, options, data.package),
      );
    }
    case 'fingerprint': {
      const { dashboardFingerprint } = await load('parts/ui/dashboardsFile.js');
      return { status: 200, body: dashboardFingerprint(args.path) ?? null };
    }
    case 'screens_get': {
      const { currentDaemonKernel } = await load('parts/ui/daemon/kernel.js');
      const daemon = await currentDaemonKernel(undefined, args.home);
      return {
        status: 200,
        body: {
          screens: [...daemon.screens.values()].map(({ declaration, builtin }) => ({ id: declaration.id, title: declaration.title, params: declaration.params, builtin })),
          ...(daemon.buildError === undefined ? {} : { buildError: daemon.buildError }),
        },
      };
    }
    case 'packages_get': {
      const { buildPackageIndex, homePackagesDir, projectPackagesDir } = await load('parts/packages/index.js');
      const { summarizePackages } = await load('parts/packages/summary.js');
      const { buildPackageProblems } = await load('parts/ui/packages.js');
      const { buildDashboards } = await load('parts/ui/dashboardsFile.js');
      const { buildRouteTable } = await load('parts/ui/routesFile.js');
      const { homeRoot } = await load('kernel/dirs.js');
      const globalPath = join(homeRoot(args.home), 'config.yml');
      let routes = { table: [], entries: [], disabled: [], failures: [], navGroups: [] };
      try {
        routes = buildRouteTable(options);
      } catch {
        // Как у наблюдателя на старте: таблица пуста.
      }
      const packages = summarizePackages(buildPackageIndex({ ...(args.projectRoot === undefined ? {} : { projectRoot: args.projectRoot }), globalPath }));
      const watcher = { currentPackages: () => packages, currentDashboards: () => buildDashboards(options), currentRoutes: () => routes };
      const { problems, pluginsError } = await buildPackageProblems(watcher, undefined, args.home);
      return {
        status: 200,
        body: {
          packages,
          problems,
          layers: { ...(args.projectRoot === undefined ? {} : { project: projectPackagesDir(args.projectRoot) }), home: homePackagesDir(globalPath) },
          ...(pluginsError === undefined ? {} : { pluginsError }),
        },
      };
    }
    case 'system_view': {
      const { buildSystem, systemSystemHost } = await load('parts/ui/system.js');
      const real = systemSystemHost();
      const manifestPath = join(args.burnexHome, 'install.json');
      const host = {
        ...real,
        now: () => args.now,
        engineRoot: args.engineRoot,
        engineVersion: () => {
          try {
            const version = JSON.parse(readFileSync(join(args.engineRoot, 'package.json'), 'utf8')).version;
            return typeof version === 'string' ? version : undefined;
          } catch {
            return undefined;
          }
        },
        manifestPath,
        readManifest: () => (existsSync(manifestPath) ? readFileSync(manifestPath, 'utf8') : undefined),
        installProbes: { ...real.installProbes, releasesDir: join(args.burnexHome, 'releases'), isGitTree: () => args.gitTree },
        launchd: {
          platform: args.platform,
          home: args.home,
          uid: 501,
          launchctl: () => ({ status: args.printed === undefined ? 1 : 0, stdout: args.printed ?? '', stderr: '' }),
        },
      };
      const view = await buildSystem({ runsRoot: args.runsRoot, home: args.home, self: args.self }, host);
      return { status: 200, body: { generatedAt: view.generatedAt, engine: view.engine, daemon: view.daemon, autostart: view.autostart } };
    }
    case 'system_log': {
      const { createMaintenance } = await load('parts/ui/runLaunch.js');
      const kind = args.kind ?? null;
      if (kind !== 'update' && kind !== 'autostart') return { status: 400, body: { error: 'kind must be "update" or "autostart"' } };
      const path = createMaintenance(args.logDir).logPath(kind);
      const lines = existsSync(path) ? readFileSync(path, 'utf8').split('\n') : [];
      if (lines.at(-1) === '') lines.pop();
      return { status: 200, body: { kind, path, lines: lines.slice(-200), ...(args.run === undefined ? {} : { run: args.run }) } };
    }
    case 'widgets_catalog': {
      const { listBuiltinWidgets } = await load('parts/ui/widgets.js');
      return { status: 200, body: { widgets: listBuiltinWidgets() } };
    }
    case 'widgets_install': {
      const { installBuiltinWidget } = await load('parts/ui/widgets.js');
      const { shownProjects } = await load('parts/ui/projects.js');
      const read = readJson('Request body must carry projectKey and id', z.object({ projectKey: z.string().min(1), id: z.string().min(1) }).strict());
      if (read.data === undefined) return read;
      const project = shownProjects(args.runsRoot).find((entry) => entry.key === read.data.projectKey);
      if (project?.path === undefined || !existsSync(project.path)) return { status: 404, body: { error: 'Project not found' } };
      const outcome = installBuiltinWidget(project.path, read.data.id);
      if (outcome.status === 'unknown') return { status: 404, body: { error: `Widget “${read.data.id}” is not in the catalog` } };
      if (outcome.status === 'exists') return { status: 409, body: { error: `Widget “${read.data.id}” already exists in this project`, file: outcome.file } };
      return { status: 200, body: { installed: { projectKey: project.key, id: read.data.id, file: outcome.file } } };
    }
    case 'page': {
      const { dashboardPage } = await load('parts/ui/daemon/assets.js');
      return { status: 200, body: dashboardPage(args.file) ?? null };
    }
    case 'exit_log': {
      const { installExitLog, noteOrphanDaemon } = await load('parts/ui/daemon/exitLog.js');
      const lines = [];
      const listeners = new Map();
      const proc = { pid: 4242, on: (event, listener) => listeners.set(event, listener), removeAllListeners: () => undefined, kill: () => undefined };
      installExitLog({ write: (line) => lines.push(line), proc, now: () => new Date(args.now) });
      listeners.get('SIGTERM')();
      listeners.get('uncaughtExceptionMonitor')('boom', 'unhandledRejection');
      listeners.get('exit')(3);
      noteOrphanDaemon({ logFile: args.logFile }, { pid: 77, started_at: args.startedAt }, new Date(args.now));
      return { status: 200, body: { lines, log: readFileSync(args.logFile, 'utf8') } };
    }
    default:
      throw new Error(`unknown op ${op}`);
  }
}

process.stdout.write(JSON.stringify(await run()));
