import type { JSX } from 'react';

import {
  fetchPackages,
  type PackageProblemView,
  type PackageResourceKind,
  type PackagesOverview,
  type PackageView,
} from '../api';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Button,
  DescriptionList,
  EmptyState,
  ErrorState,
  Icon,
  LoadingState,
  Page,
  PageHeader,
  Section,
  StatusBadge,
  Truncate,
  type StatusKind,
} from '@burnex/ui';
import { useResource } from '../useResource';
import './packages.css';

/**
 * Экран «Packages» (`ui-packages-screen`): пакеты слоёв проекта и home, что
 * каждый приносит поимённо, действует ли он, а если нет или если отказал его
 * ресурс — почему. Только чтение: витрина в каталог пакета не пишет. Экран
 * читает `GET /api/packages` при открытии и по кнопке; демон пересобирает
 * сводку сам, так что повторный запрос видит новые пакеты без перезапуска.
 */

const PAGE_TITLE = 'Packages';
const PAGE_DESCRIPTION =
  'Packages of the project and home layers: what each one brings, whether it is in effect, and which of its resources failed.';

/** Порядок видов — порядок `ResourceKind` в сводке. */
const KIND_ORDER: readonly PackageResourceKind[] = [
  'pipelines',
  'steps',
  'scripts',
  'plugins',
  'widgets',
  'dashboards',
  'routes',
];

const LAYERS: readonly { readonly layer: 'project' | 'home'; readonly title: string }[] = [
  { layer: 'project', title: 'Project' },
  { layer: 'home', title: 'Home' },
];

/** Статус пакета — общей шкалой состояний: действует, сломан, перекрыт. */
const STATUS_KIND: Readonly<Record<PackageView['status'], StatusKind>> = {
  ok: 'success',
  broken: 'failed',
  shadowed: 'skipped',
};

const STATUS_TITLE: Readonly<Record<PackageView['status'], string>> = {
  ok: 'In effect',
  broken: 'Broken',
  shadowed: 'Shadowed',
};

/** Пайплайн пакета вызывается адресом `<пакет>:<имя>`; прочие виды — собственным именем. */
function resourceLabel(pack: PackageView, kind: PackageResourceKind, name: string): string {
  return kind === 'pipelines' ? `${pack.name}:${name}` : name;
}

function problemsOf(problems: readonly PackageProblemView[], pack: PackageView): readonly PackageProblemView[] {
  return problems.filter((problem) => problem.layer === pack.layer && problem.packages.includes(pack.name));
}

function describeProblem(problem: PackageProblemView, pack: PackageView): string {
  const target = problem.id === undefined ? problem.kind : `${problem.kind} ${problem.id}`;
  const others = problem.packages.filter((name) => name !== pack.name);
  return others.length === 0 ? target : `${target} (also provided by ${others.join(', ')})`;
}

function Contents({ pack }: { readonly pack: PackageView }): JSX.Element {
  const kinds = KIND_ORDER.filter((kind) => (pack.contents[kind]?.length ?? 0) > 0);
  const inEffect = pack.status === 'ok';
  if (kinds.length === 0) return <p className="packages-contents-empty">No resources.</p>;
  const items: { key: string; term: string; description: JSX.Element }[] = kinds.map((kind) => ({
    key: kind,
    term: kind,
    description: <span className="mono">{(pack.contents[kind] ?? []).map((name) => resourceLabel(pack, kind, name)).join(', ')}</span>,
  }));
  const needs = Object.entries(pack.unmetNeeds ?? {});
  if (needs.length > 0) {
    items.push({
      key: 'needs',
      term: 'needs',
      description: (
        <span className="packages-needs">{needs.map(([kind, names]) => `${kind} ${names.join(', ')}`).join('; ')}</span>
      ),
    });
  }
  return (
    <div className={inEffect ? 'packages-contents' : 'packages-contents packages-contents-muted'}>
      {inEffect ? null : <p className="packages-contents-note">Not used in lookup</p>}
      <DescriptionList items={items} className="packages-dl" />
    </div>
  );
}

function PackageCard({
  pack,
  problems,
}: {
  readonly pack: PackageView;
  readonly problems: readonly PackageProblemView[];
}): JSX.Element {
  return (
    <article className="packages-card" aria-label={`${pack.name} package`}>
      <header className="packages-card-head">
        <div className="packages-card-title">
          <span className="packages-name mono">{pack.name}</span>
          {pack.version === undefined ? null : <span className="packages-version">{pack.version}</span>}
          <StatusBadge kind={STATUS_KIND[pack.status]} label={STATUS_TITLE[pack.status]} size="sm" />
        </div>
        {pack.description === undefined || pack.description === '' ? null : (
          <p className="packages-description">{pack.description}</p>
        )}
        <Truncate text={pack.dir} mono className="packages-dir" />
      </header>
      {pack.status === 'broken' && pack.reason !== undefined ? (
        <Alert variant="destructive" className="packages-reason">
          <AlertDescription>{pack.reason}</AlertDescription>
        </Alert>
      ) : null}
      {pack.status === 'shadowed' ? (
        <p className="packages-shadowed">Shadowed by a {pack.shadowedBy ?? 'project'} package of the same name.</p>
      ) : null}
      <Contents pack={pack} />
      {problems.length === 0 ? null : (
        <ul className="packages-problems">
          {problems.map((problem) => (
            <li key={`${problem.kind}:${problem.id ?? ''}:${problem.packages.join('+')}`}>
              <Alert variant="destructive" className="packages-problem">
                <AlertTitle>{describeProblem(problem, pack)}</AlertTitle>
                <AlertDescription>
                  <span className="packages-problem-message">{problem.message}</span>
                  {problem.file === undefined ? null : <Truncate text={problem.file} mono className="packages-hint" />}
                </AlertDescription>
              </Alert>
            </li>
          ))}
        </ul>
      )}
    </article>
  );
}

/** Разметка по готовому ответу — отдельно от чтения, чтобы проверять её без сети. */
export function PackagesList({ overview }: { readonly overview: PackagesOverview }): JSX.Element {
  return (
    <>
      {overview.pluginsError === undefined ? null : (
        <Alert variant="destructive" className="packages-plugins-error">
          <AlertTitle>Plugin tree was not built</AlertTitle>
          <AlertDescription>Plugin failures of packages are not shown: {overview.pluginsError}</AlertDescription>
        </Alert>
      )}
      {LAYERS.map(({ layer, title }) => {
        const packs = overview.packages.filter((pack) => pack.layer === layer);
        const dir = overview.layers?.[layer];
        return (
          <Section
            key={layer}
            title={title}
            count={packs.length}
            className="packages-layer"
            {...(dir === undefined ? {} : { description: <Truncate text={dir} mono className="packages-layer-dir" /> })}
          >
            {packs.length === 0 ? (
              <EmptyState
                size="compact"
                icon="package"
                title="No packages"
                description={
                  dir === undefined ? (
                    'This layer has no packages directory.'
                  ) : (
                    <>
                      Put a package directory into <code>{dir}</code>.
                    </>
                  )
                }
              />
            ) : (
              <div className="packages-grid">
                {packs.map((pack) => (
                  <PackageCard key={`${pack.layer}:${pack.name}`} pack={pack} problems={problemsOf(overview.problems, pack)} />
                ))}
              </div>
            )}
          </Section>
        );
      })}
    </>
  );
}

export function Packages(): JSX.Element {
  const resource = useResource(fetchPackages);
  const busy = resource.loading || resource.reloading;

  const actions = (
    <Button variant="secondary" disabled={busy} onClick={resource.reload}>
      <Icon name="refresh-cw" />
      {busy ? 'Refreshing…' : 'Refresh'}
    </Button>
  );

  return (
    <Page>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} actions={actions} />
      {resource.data !== undefined ? (
        <>
          {resource.error === undefined ? null : (
            <Alert variant="destructive">
              <AlertTitle>Couldn't refresh packages</AlertTitle>
              <AlertDescription>{resource.error}</AlertDescription>
            </Alert>
          )}
          <div className={resource.reloading ? 'packages-body packages-stale' : 'packages-body'} aria-busy={resource.reloading}>
            <PackagesList overview={resource.data} />
          </div>
        </>
      ) : resource.error !== undefined ? (
        <ErrorState title="Couldn't load packages" description={resource.error} onRetry={resource.reload} retrying={resource.reloading} />
      ) : (
        <LoadingState label="Loading packages…" variant="cards" rows={3} />
      )}
    </Page>
  );
}
