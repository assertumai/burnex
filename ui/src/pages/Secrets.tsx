import type { JSX } from 'react';

import {
  fetchSecrets,
  type CredentialView,
  type ProjectSecretsView,
  type SecretsPipelineError,
  type SecretStatus,
  type SecretsOverview,
  type SecretView,
} from '../api';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Button,
  EmptyState,
  ErrorState,
  Icon,
  LoadingState,
  Page,
  PageHeader,
  Section,
  StatusBadge,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Truncate,
  type StatusKind,
} from '@burnex/ui';
import { failureDetails, failurePlace, groupFailures } from '../failureGroups';
import { useResource } from '../useResource';
import './secrets.css';

/**
 * Экран «Secrets» (`ui-secrets-screen`): какие секреты ждут известные
 * пайплайны и бэкенды, каким провайдером и разрешаются ли они сейчас. Значений
 * здесь нет и быть не может: демон их не отдаёт, а тип ответа не имеет для них
 * поля. Экран читает `GET /api/secrets` при открытии и по кнопке — не по
 * потоку событий: каждое чтение — настоящая проба провайдеров.
 */

const PAGE_TITLE = 'Secrets';
const PAGE_DESCRIPTION = 'Which secrets your pipelines need and whether each one resolves right now. Values are never shown.';

/** Владелец встроенного провайдера — так реестр демона называет вклад самого движка (`BUILTIN_OWNER`, `src/kernel/kernel.ts`). */
const BUILTIN_OWNER = 'встроенный';

export const STATUS_TITLE: Readonly<Record<SecretStatus, string>> = {
  resolved: 'Resolves',
  'not-found': 'Not found',
  'provider-unavailable': 'Provider unavailable',
};

/** Нашёлся — успех; не нашёлся — отказ запуска; провайдер недоступен — дальше не пускает. */
const STATUS_KIND: Readonly<Record<SecretStatus, StatusKind>> = {
  resolved: 'success',
  'not-found': 'failed',
  'provider-unavailable': 'blocked',
};

function formatParams(params: Readonly<Record<string, unknown>>): string {
  return Object.entries(params)
    .map(([key, value]) => `${key}=${typeof value === 'string' ? value : JSON.stringify(value)}`)
    .join(' ');
}

/** Последняя папка пути — имя проекта, каким его называют остальные экраны. */
function projectFolder(path: string): string {
  return path.split(/[\\/]+/).filter((part) => part.length > 0).at(-1) ?? path;
}

function StatusCell({ entry }: { readonly entry: SecretView | CredentialView }): JSX.Element {
  return (
    <TableCell data-label="Status" className="secrets-status">
      <StatusBadge kind={STATUS_KIND[entry.status]} label={STATUS_TITLE[entry.status]} size="sm" />
      {entry.reason === undefined ? null : (
        <div className="secrets-reason">
          {entry.reason}
          {entry.reasonHint === undefined ? null : <span className="secrets-hint">{entry.reasonHint}</span>}
        </div>
      )}
    </TableCell>
  );
}

function ProviderCell({ provider, params }: { readonly provider: string; readonly params: Readonly<Record<string, unknown>> }): JSX.Element {
  const text = formatParams(params);
  return (
    <TableCell data-label="Provider">
      <span className="mono">{provider}</span>
      {text === '' ? null : <div className="secrets-sub mono">{text}</div>}
    </TableCell>
  );
}

function SecretRow({ secret }: { readonly secret: SecretView }): JSX.Element {
  return (
    <TableRow>
      <TableCell>
        <div className="secrets-name">
          <span className="mono">{secret.name}</span>
          {secret.unused ? <span className="secrets-unused">not used</span> : null}
        </div>
        <div className="secrets-sub">
          as <span className="mono">{secret.env}</span>
        </div>
      </TableCell>
      <ProviderCell provider={secret.provider} params={secret.params} />
      <TableCell data-label="Used by">
        {secret.usedBy.length === 0 ? (
          <span className="dim">—</span>
        ) : (
          <ul className="secrets-usage">
            {secret.usedBy.map((usage) => (
              <li key={usage.pipeline}>
                <span className="mono">{usage.pipeline}</span>
                <span className="dim"> · {usage.steps.join(', ')}</span>
              </li>
            ))}
          </ul>
        )}
      </TableCell>
      <StatusCell entry={secret} />
    </TableRow>
  );
}

function CredentialRow({ credential }: { readonly credential: CredentialView }): JSX.Element {
  return (
    <TableRow>
      <TableCell>
        <div className="secrets-name">
          <span className="mono">{credential.backend}</span>
          {credential.inUse ? null : <span className="secrets-unused">backend not used</span>}
        </div>
        <div className="secrets-sub">
          as <span className="mono">{credential.variable}</span> · <Truncate text={credential.at} mono className="secrets-at" />
        </div>
      </TableCell>
      <ProviderCell provider={credential.provider} params={credential.params} />
      <StatusCell entry={credential} />
    </TableRow>
  );
}

function Head({ columns }: { readonly columns: readonly string[] }): JSX.Element {
  return (
    <TableHeader>
      <TableRow>
        {columns.map((column) => (
          <TableHead key={column}>{column}</TableHead>
        ))}
      </TableRow>
    </TableHeader>
  );
}

type FailureFields = Pick<SecretsPipelineError, 'errorFile' | 'errorAt' | 'errorHint'>;

/**
 * Место и подсказка отказа — как на «Pipelines»: файл ошибки (работа может
 * прийти по `uses` из другого файла), путь внутри документа и совет.
 * Без них отказ называет беду, но не отвечает «где именно».
 */
function FailureDetails({ failure }: { readonly failure: FailureFields }): JSX.Element {
  const { errorFile, errorAt, errorHint } = failure;
  return (
    <>
      {errorFile === undefined && errorAt === undefined ? null : (
        <AlertDescription>
          where: {errorFile === undefined ? null : <span className="mono">{errorFile}</span>}
          {errorFile === undefined || errorAt === undefined ? null : ' · '}
          {errorAt === undefined ? null : <span className="mono">{errorAt}</span>}
        </AlertDescription>
      )}
      {errorHint === undefined ? null : <AlertDescription>{errorHint}</AlertDescription>}
    </>
  );
}

function Providers({ providers }: { readonly providers: ProjectSecretsView['providers'] }): JSX.Element {
  return (
    <span className="secrets-providers">
      Providers:{' '}
      {providers.map((provider, index) => (
        <span key={provider.name}>
          {index === 0 ? null : ', '}
          <span className="mono">{provider.name}</span>
          {provider.owner === BUILTIN_OWNER ? null : <span>{` (${provider.owner})`}</span>}
        </span>
      ))}
    </span>
  );
}

function ProjectSection({ project }: { readonly project: ProjectSecretsView }): JSX.Element {
  const secrets = project.secrets.length;
  return (
    <Section
      className="secrets-project"
      title={projectFolder(project.projectPath)}
      description={<Providers providers={project.providers} />}
      {...(secrets === 0 ? {} : { count: secrets })}
    >
      <div className="secrets-body">
        {project.pipelineErrors.map((failure) => (
          <Alert key={failure.pipeline} variant="destructive" className="secrets-pipeline-error">
            <AlertTitle>
              <span className="mono">{failure.pipeline}</span> could not be read
            </AlertTitle>
            <AlertDescription>{failure.error}</AlertDescription>
            <FailureDetails failure={failure} />
          </Alert>
        ))}

        {secrets === 0 ? null : (
          <Table sticky stack className="secrets-table">
            <Head columns={['Secret', 'Provider', 'Used by', 'Status']} />
            <TableBody>
              {project.secrets.map((secret) => (
                <SecretRow key={`${secret.name}:${secret.provider}:${secret.env}:${formatParams(secret.params)}`} secret={secret} />
              ))}
            </TableBody>
          </Table>
        )}

        {project.credentials.length === 0 ? null : (
          <div className="secrets-credentials">
            <h3 className="secrets-subhead">Backend credentials</h3>
            <Table sticky stack className="secrets-table">
              <Head columns={['Backend', 'Provider', 'Status']} />
              <TableBody>
                {project.credentials.map((credential) => (
                  <CredentialRow key={credential.at} credential={credential} />
                ))}
              </TableBody>
            </Table>
          </div>
        )}
      </div>
    </Section>
  );
}

/** Проекту есть что показать: секреты, ключи бэкендов или пайплайн с отказом. */
function hasContent(project: ProjectSecretsView): boolean {
  return project.secrets.length > 0 || project.credentials.length > 0 || project.pipelineErrors.length > 0;
}

/** Разметка по готовому ответу — отдельно от загрузки, чтобы проверяться статическим рендером. */
export function SecretsList({ overview }: { readonly overview: SecretsOverview }): JSX.Element {
  if (overview.projects.length === 0) {
    return (
      <EmptyState
        icon="key-round"
        title="No projects"
        description={
          <>
            The daemon lists the secrets of the projects whose runs it can see. Add a project on the Projects screen or
            run <code>burnex run</code> in one.
          </>
        }
      />
    );
  }
  // Одна беда на экран — одной записью; проекты без секретов — одной строкой,
  // а не пустым разделом у каждого (`ui-dashboard`, «Единая анатомия экрана»).
  const broken = groupFailures(
    overview.projects.filter((project) => project.error !== undefined),
    (project) => project,
  );
  const shown = overview.projects.filter((project) => project.error === undefined && hasContent(project));
  const quiet = overview.projects.filter((project) => project.error === undefined && !hasContent(project)).length;
  return (
    <>
      {broken.map((group) => {
        const place = failurePlace(group.failure);
        return (
          <ErrorState
            key={`${group.failure.error}:${place ?? ''}`}
            size="compact"
            className="secrets-broken"
            title={
              group.items.length === 1
                ? `Secrets of ${projectFolder(group.items[0]?.projectPath ?? '')} can’t be read`
                : `Secrets of ${group.items.length} projects can’t be read`
            }
            description={
              <>
                The configuration does not load
                {place === undefined ? '.' : <>: <span className="mono">{place}</span></>}
              </>
            }
            details={<pre className="secrets-broken-details">{failureDetails(group.failure)}</pre>}
          />
        );
      })}
      {shown.length === 0 && broken.length === 0 ? (
        <EmptyState
          icon="key-round"
          title="No secrets declared"
          description={
            <>
              No pipeline declares secrets yet. Declare them once by name under the top-level <code>secrets:</code> key;
              a step that names one gets it as an environment variable. Reference: <code>docs/pipeline-format.md</code>.
            </>
          }
        />
      ) : (
        <>
          {shown.map((project) => (
            <ProjectSection key={project.projectKey} project={project} />
          ))}
          {quiet === 0 ? null : (
            <p className="secrets-quiet">
              {quiet === 1 ? '1 project declares no secrets.' : `${quiet} projects declare no secrets.`}
            </p>
          )}
        </>
      )}
    </>
  );
}

export function Secrets(): JSX.Element {
  // Пробы провайдеров ходят в связку ключей и сеть; ответ может идти
  // секундами — прежняя таблица на это время остаётся, приглушённая.
  const resource = useResource(fetchSecrets);
  const checking = resource.loading || resource.reloading;

  const actions = (
    <Button variant="secondary" disabled={checking} onClick={resource.reload}>
      <Icon name="refresh-cw" />
      {checking ? 'Checking…' : 'Check again'}
    </Button>
  );

  return (
    <Page width="wide">
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} actions={actions} />
      {resource.data !== undefined ? (
        <>
          {resource.error === undefined ? null : (
            <Alert variant="destructive">
              <AlertTitle>Could not check the secrets again</AlertTitle>
              <AlertDescription>{resource.error}</AlertDescription>
            </Alert>
          )}
          <div className={resource.reloading ? 'secrets-stale' : undefined} aria-busy={resource.reloading}>
            <SecretsList overview={resource.data} />
          </div>
        </>
      ) : resource.error !== undefined ? (
        <ErrorState title="Couldn't load secrets" description={resource.error} onRetry={resource.reload} retrying={resource.reloading} />
      ) : (
        <LoadingState label="Checking secrets…" />
      )}
    </Page>
  );
}
