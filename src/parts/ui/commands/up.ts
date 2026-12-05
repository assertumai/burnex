import { fileURLToPath } from 'node:url';
import { hasLegacyCabinet, legacyCabinetDiagnostic, migrateHomeRoot } from '../../../kernel/dirs.js';

import { enginePackageRoot } from '../../pipeline/document/packagePaths.js';
import { daemonEntryPath, readManifestQuietly } from '../../install/entry.js';
import { installManifestPath } from '../../install/manifest.js';
import { PLUGINS_PATCH_FILE, resolveConfig } from '../../pipeline/config/resolve.js';
import { BurnexError, ExitCode, type ExitCodeValue } from '../../../kernel/errors.js';
import {
  claimRecord,
  daemonPaths,
  describeDaemon,
  isAddressInUse,
  portBusyError,
  readRecord,
  runningDaemon,
  startDetached,
  stopDaemon,
  writeRecord,
} from '../daemon/daemon.js';
import { installExitLog, noteOrphanDaemon } from '../daemon/exitLog.js';
import { installAgent, requireMacos, systemHost, type LaunchdHost } from '../daemon/launchd.js';
import { createUiServer } from '../daemon/server.js';
import { commandRow } from '../../../kernel/cli/commandRow.js';
import type { ParsedArgs } from '../../../kernel/cli/args.js';

/** Точка входа CLI: её же демон запускает сам себя в фоне с --foreground. */
function binPath(): string {
  return fileURLToPath(new URL('../../../bin.js', import.meta.url));
}

/**
 * `burnex up` — поднять витрину.
 *
 * По умолчанию отсоединяется: смысл наблюдательного пункта в том, что он
 * поднят всегда, а команда, занимающая терминал, этому противоречит — её
 * закрывают вместе с окном.
 */
export async function runUpCommand(
  args: ParsedArgs,
  write: (line: string) => void,
  cwd: string,
  host: LaunchdHost = systemHost(),
  engineRoot: string = enginePackageRoot(),
): Promise<ExitCodeValue> {
  // Отказ вне macOS раньше чтения конфигурации: причина не зависит от неё.
  if (args.flags.install === true) requireMacos(host, '--install');

  // Перенос ~/.stepcast → ~/.burnex делают команды, трогающие домашний каталог
  // намеренно (`up`, `update`, install.sh), а не каждое чтение путей.
  const migrated = migrateHomeRoot(host.home);
  if (migrated !== undefined) write(`домашний каталог ${migrated.from} переименован в ${migrated.to}; на прежнем месте оставлена ссылка для установленного релиза`);

  // Сломанный патч плагинов витрину не останавливает: она нужна, чтобы
  // показать причину. Состав собирается без этого патча, а сама витрина
  // называет отказ своей сборки ядра на экране (`configProblem.ts`).
  const { config } = resolveConfig({
    cwd,
    onBrokenPatch: (error) => {
      write(`предупреждение: ${error.message} (${error.file ?? PLUGINS_PATCH_FILE}) — витрина поднимается без плагинов из этого патча; причину покажет и она сама. Исправьте файл: burnex plugins проверит его`);
    },
  });
  if (hasLegacyCabinet(cwd)) {
    const warning = legacyCabinetDiagnostic(cwd);
    write(`предупреждение: ${warning.message} (${warning.file}). ${warning.hint}`);
  }
  const paths = daemonPaths(host.home);
  // Один путь и для агента, и для отсоединённого демона: иначе `update` поднимал бы разные версии.
  const entry = daemonEntryPath({
    engineRoot,
    manifest: readManifestQuietly(installManifestPath(process.env, host.home)),
    fallback: binPath(),
  });
  const port = config.ui.port;

  if (args.flags.foreground === true) {
    // Второй демон на том же домашнем каталоге запрещён и здесь, а не только у
    // отсоединённого запуска: два сервиса триггеров обходили бы одни
    // расписания. Запись с собственным pid оставил родитель — `up` без флага,
    // породивший этот процесс.
    const other = runningDaemon(paths);
    if (other !== undefined && other.pid !== process.pid) {
      throw new BurnexError(`Витрина уже поднята: процесс ${other.pid}, http://127.0.0.1:${other.port}`, {
        hint: 'Остановить её: burnex down',
      });
    }
    let server;
    try {
      // Конфигурация нужна витрине для разбора пайплайнов: раскрытие
      // опирается на умолчания так же, как их применяет прогон. `projectRoot`
      // — каталог, в котором поднята витрина: проектный слой таблицы
      // маршрутов ищется от него (`ui-daemon`, «Демон знает корень проекта»).
      // Сервис триггеров живёт в демоне: расписания срабатывают, пока он поднят.
      server = await createUiServer({
        runsRoot: config.runs.root,
        port,
        config,
        projectRoot: cwd,
        triggers: true,
      });
    } catch (error) {
      if (isAddressInUse(error)) throw portBusyError(port, error);
      throw error;
    }

    // Запись о себе демон пишет сам: поднятый `up --foreground` в терминале
    // или агентом launchd иначе не виден ни `doctor`, ни `down`, ни
    // повторному `up`. Снимается она на выходе — только своя.
    const release = claimRecord(paths, { pid: process.pid, port: server.port, started_at: new Date().toISOString(), cwd });
    write(`витрина: http://127.0.0.1:${server.port}`);
    write(`наблюдение за ${config.runs.root}`);
    // С этого момента причина завершения попадает в лог (`ui.log` у демона).
    installExitLog({ write, onStop: release });
    // Процесс держится сервером и живёт до сигнала прерывания.
    return ExitCode.ok;
  }

  if (args.flags.install === true) {
    // Агент займёт порт сам: отсоединённый демон, поднятый обычным `up`, ему мешал бы.
    stopDaemon(paths);
    const plist = installAgent(host, {
      execPath: process.execPath,
      binPath: entry,
      workingDirectory: cwd,
      logFile: paths.logFile,
      env: process.env,
    });
    write(`автозапуск установлен: ${plist}`);
    write(`витрина: http://127.0.0.1:${port}`);
    write('убрать автозапуск: burnex down --uninstall');
    return ExitCode.ok;
  }

  // Повторный запуск — не ошибка: человек хочет открыть дашборд, а не узнать,
  // что он уже открыт. Печатаются те же сведения, что дала бы команда о
  // состоянии демона, — поэтому отдельной такой команды и нет.
  // Запись читается до `runningDaemon`: та стирает осиротевший файл молча.
  const previous = readRecord(paths);
  const running = runningDaemon(paths);
  if (previous !== undefined && running === undefined) noteOrphanDaemon(paths, previous);
  if (running !== undefined) {
    for (const line of describeDaemon(running)) write(line);
    return ExitCode.ok;
  }

  const pid = startDetached({ paths, argv: [entry, 'up', '--foreground'] });
  writeRecord(paths, { pid, port, started_at: new Date().toISOString(), cwd });

  write(`витрина: http://127.0.0.1:${port}`);
  write(`процесс: ${pid}`);
  write('остановить: burnex down');
  return ExitCode.ok;
}

export const row = commandRow({
  name: 'up',
  spec: {
    description: 'поднять витрину: наблюдение за всеми прогонами в браузере',
    flags: {
      foreground: {
        kind: 'boolean',
        description: 'держать сервер в текущем терминале, не отсоединяя его',
      },
      install: {
        kind: 'boolean',
        description: 'поставить демон на автозапуск через launchd (только macOS)',
      },
    },
    group: 'observe',
    order: 6,
    examples: ['burnex up', 'burnex up --foreground'],
  },
  run: (args, io, env) => runUpCommand(args, io.out, env.cwd),
});
