import { isPanelStep, type ExpandedPipeline, type Job, type Substitution } from '../document/model.js';
import type { Diagnostic } from './lint.js';

/**
 * Линт сервисов работ (`services:`): ссылки `${services.*}` и `${service.*}`,
 * спор за порт внутри работы и сервис в рабочей копии пользователя.
 *
 * Отдельный модуль, а не ветки `lint.ts`: правила касаются одного ключа
 * работы и одного пространства подстановок, и держать их рядом проще, чем
 * разносить по общему обходу.
 */

const SERVICE_FIELDS = ['host', 'port', 'url'];

export function checkServices(expanded: ExpandedPipeline, push: (diagnostic: Diagnostic) => void): void {
  const { pipeline, substitutions } = expanded;
  const jobs = new Map(pipeline.jobs.map((job) => [job.id, job]));
  const flagged = new Set<string>();

  for (const [key, list] of substitutions) {
    for (const item of list) {
      if (item.namespace !== 'services' && item.namespace !== 'service') continue;
      const problem = referenceProblem(key, item, jobs);
      if (problem === undefined) continue;
      const seen = `${key}|${item.expression}`;
      if (flagged.has(seen)) continue;
      flagged.add(seen);
      push({
        severity: 'error',
        message: problem.message,
        ...(item.origin === undefined
          ? { file: item.file ?? pipeline.file, at: key }
          : { file: item.origin, at: `${item.line}:${item.column}` }),
        hint: problem.hint,
      });
    }
  }

  for (const job of pipeline.jobs) {
    if (job.services === undefined) continue;
    checkPorts(job, push);
    checkHttpProbes(job, push);
    if (job.workspace.mode === 'cwd' && job.steps.some((step) => step.kind === 'agent' || isPanelStep(step))) {
      push({
        severity: 'warning',
        message: `Сервисы работы ${job.id} запускаются в рабочей копии пользователя (workspace: cwd)`,
        file: job.source,
        at: `jobs.${job.id}.services`,
        hint: 'Файлы, которые пишет сервис (кэш сборки, логи), попадут в изменения агентских шагов и в changed_only. Объявите workspace: worktree либо направьте вывод сервиса за пределы дерева',
      });
    }
  }
}

function referenceProblem(
  key: string,
  item: Substitution,
  jobs: ReadonlyMap<string, Job>,
): { message: string; hint: string } | undefined {
  const shown = `\${${item.expression}}`;
  const [, jobId, section, own] = key.split('.');
  const job = key.startsWith('jobs.') && jobId !== undefined ? jobs.get(jobId) : undefined;
  if (job === undefined) {
    return {
      message: `Подстановка ${shown} вне работы — сервисы есть только у работ`,
      hint: 'Сошлитесь на сервис из шага работы, объявившей его в services:',
    };
  }
  if (section === 'display') {
    return {
      message: `Работа ${job.id} подставляет ${shown} в display`,
      hint: 'Подпись раскрывает витрина уже после работы, когда её сервисов нет',
    };
  }

  const segments = item.path.split('.');
  const inService = section === 'services';
  if (item.namespace === 'service' && !inService) {
    return {
      message: `Работа ${job.id} подставляет ${shown} вне объявления сервиса`,
      hint: '${service.*} называет сервис, в объявлении которого стоит; из шага сошлитесь на ${services.<имя>.url}',
    };
  }

  const name = item.namespace === 'service' ? own : segments[0];
  const field = item.namespace === 'service' ? segments[0] : segments[1];
  const service = job.services?.find((candidate) => candidate.name === name);
  if (service === undefined) {
    const declared = job.services?.map((candidate) => candidate.name) ?? [];
    return {
      message: `Работа ${job.id} подставляет ${shown} — сервиса ${name ?? '?'} у неё нет`,
      hint: declared.length === 0 ? 'Объявите сервис в services: этой работы' : `Объявлены: ${declared.join(', ')}`,
    };
  }
  if (field === undefined || !SERVICE_FIELDS.includes(field) || segments.length > (item.namespace === 'service' ? 1 : 2)) {
    return {
      message: `Работа ${job.id} подставляет ${shown} — у сервиса нет такого поля`,
      hint: `Сервис даёт ${SERVICE_FIELDS.join(', ')}`,
    };
  }
  if ((field === 'port' || field === 'url') && service.port === undefined) {
    return {
      message: `Работа ${job.id} подставляет ${shown}, а сервис ${service.name} не объявляет port`,
      hint: 'Объявите port: auto (движок выделит свободный) либо номер порта',
    };
  }
  return undefined;
}

function checkPorts(job: Job, push: (diagnostic: Diagnostic) => void): void {
  const owners = new Map<number, string>();
  for (const service of job.services ?? []) {
    if (typeof service.port !== 'number') continue;
    const other = owners.get(service.port);
    if (other === undefined) {
      owners.set(service.port, service.name);
      continue;
    }
    push({
      severity: 'error',
      message: `Сервисы ${other} и ${service.name} работы ${job.id} объявляют один порт ${service.port}`,
      file: job.source,
      at: `jobs.${job.id}.services.${service.name}.port`,
      hint: 'Второй сервис не сможет слушать занятый порт; объявите другой порт либо port: auto',
    });
  }
}

/**
 * Адрес пробы `ready.http`: полный (`http://…`, `https://…`), подстановка
 * (`${service.url}/…`) либо путь от корня (`/health`) — последний раскрывается
 * от адреса самого сервиса и потому требует его `port`. Всякий другой адрес
 * проба не откроет ни разу и простоит весь `ready.timeout`.
 */
function checkHttpProbes(job: Job, push: (diagnostic: Diagnostic) => void): void {
  for (const service of job.services ?? []) {
    if (service.ready.kind !== 'http') continue;
    const target = service.ready.target ?? '';
    if (/^https?:\/\//.test(target) || target.startsWith('${')) continue;
    const at = `jobs.${job.id}.services.${service.name}.ready.http`;
    if (target.startsWith('/')) {
      if (service.port !== undefined) continue;
      push({
        severity: 'error',
        message: `Проба ready.http сервиса ${service.name} работы ${job.id} — путь ${target}, а сервис не объявляет port`,
        file: job.source,
        at,
        hint: 'Путь раскрывается от адреса самого сервиса, а адреса без порта нет. Объявите port (auto или номер) либо укажите полный адрес: http://127.0.0.1:<порт>/health',
      });
      continue;
    }
    push({
      severity: 'error',
      message: `Проба ready.http сервиса ${service.name} работы ${job.id} — не адрес: ${target}`,
      file: job.source,
      at,
      hint: 'Укажите полный адрес (http://127.0.0.1:8080/health), ${service.url}/health либо путь от корня (/health) при объявленном port',
    });
  }
}
