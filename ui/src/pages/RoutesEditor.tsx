import { useState, type FormEvent, type JSX } from 'react';

import type { RouteDefinition } from '../../../src/parts/ui/routes.ts';
import {
  Alert,
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  EmptyState,
  ErrorState,
  Field,
  Icon,
  Input,
  LoadingState,
  Page,
  PageHeader,
  Section,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  StatusBadge,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tooltip,
  Truncate,
  toast,
} from '@burnex/ui';
import { TargetLink } from '../routeLink';
import { useRoute } from '../router';
import { useResource } from '../useResource';
import './routes.css';

/**
 * Экран «Маршруты»: перечень действующих маршрутов с источником каждого
 * поля и диагностикой, добавление и правка через `POST /api/routes`
 * (`ui-routes`, design.md Решение 11, 12). Та же половина вносится и в
 * ключ перечня на неизвестном адресе (`ui/src/screens/routes.tsx`) — строка
 * состава одна, каркас лишь выбирает, где её показать.
 */

export interface RouteFieldSource {
  readonly layer: 'builtin' | 'home' | 'project';
  /** Пакет, чей `routes.yml` дал поле (`packages-directory-layer`); `layer` — слой самого пакета. */
  readonly package?: string;
  readonly file: string;
}

export interface RouteSources {
  readonly path: RouteFieldSource;
  readonly target: RouteFieldSource;
  readonly params?: RouteFieldSource;
  readonly values?: RouteFieldSource;
  readonly navTitle?: RouteFieldSource;
  readonly navOrder?: RouteFieldSource;
  readonly navGroup?: RouteFieldSource;
  readonly navActiveFor?: RouteFieldSource;
  readonly enabled?: RouteFieldSource;
}

export interface RouteRow extends RouteDefinition {
  readonly sources: RouteSources;
}

/** Отключённая строка: в действующей таблице её нет, но включить её обратно — та же форма (`ui-routes`, Решение 12). */
export interface DisabledRouteRow {
  readonly id: string;
  readonly path?: string;
  readonly target?: { readonly kind: string; readonly id: string };
  readonly nav?: RouteDefinition['nav'];
  readonly disabledBy: RouteFieldSource;
}

interface RoutesResponse {
  readonly routes: readonly RouteRow[];
  readonly disabled?: readonly DisabledRouteRow[];
  /** Битый `routes.yml` пакета или `id` в двух пакетах слоя: исключено только это, остальная таблица действует. */
  readonly packageFailures?: readonly { readonly packages: readonly string[]; readonly id?: string; readonly message: string }[];
  readonly buildError?: string;
}

/** Подписи полей строки маршрута — перечень источников читается человеком, а не по именам ключей ответа. */
const FIELD_LABEL: Readonly<Record<keyof RouteSources, string>> = {
  path: 'path',
  target: 'target',
  params: 'target params',
  values: 'value list',
  navTitle: 'menu title',
  navOrder: 'menu order',
  navGroup: 'menu group',
  navActiveFor: 'active for',
  enabled: 'enabled',
};

const FIELD_ORDER: readonly (keyof RouteSources)[] = [
  'path',
  'target',
  'params',
  'values',
  'navTitle',
  'navOrder',
  'navGroup',
  'navActiveFor',
  'enabled',
];

/**
 * Имя источника поля: встроенный слой — словом `bundled`, без пути к файлу
 * поставки (путь внутри релиза ничего пользователю не говорит и меняется с
 * каждой версией); домашний и проектный слои — файлом, который он правит.
 */
function sourceLabel(source: RouteFieldSource): string {
  if (source.layer === 'builtin') return 'bundled';
  return source.package === undefined ? source.layer : `${source.layer} · package ${source.package}`;
}

export interface FieldSourceLine {
  readonly field: string;
  readonly source: string;
  readonly file: string;
}

/**
 * Источник каждого поля, а не одной лишь строки (`ui-routes`, «Перечень с
 * источниками»; design.md Решение 2): слияние идёт по листьям. Поля из
 * файлов пользователя названы поимённо; поля поставки сведены в одно слово
 * `bundled` — у встроенной строки это вся её родословная, и восемь строк
 * «— bundled» под каждым маршрутом были бы шумом, а не сведением.
 */
export function fieldSourceSummary(sources: RouteSources): { readonly custom: readonly FieldSourceLine[]; readonly bundled: boolean } {
  const fields = FIELD_ORDER.filter((field) => sources[field] !== undefined);
  const custom = fields
    .filter((field) => (sources[field] as RouteFieldSource).layer !== 'builtin')
    .map((field) => {
      const source = sources[field] as RouteFieldSource;
      return { field: FIELD_LABEL[field], source: sourceLabel(source), file: source.file };
    });
  return { custom, bundled: custom.length < fields.length };
}

function FieldSources({ sources }: { readonly sources: RouteSources }): JSX.Element {
  const { custom, bundled } = fieldSourceSummary(sources);
  // Все поля из одного файла — одна строка, а не повтор того же слоя на каждое поле.
  const first = custom[0];
  const single =
    !bundled && first !== undefined && custom.length > 1 && custom.every((line) => line.source === first.source && line.file === first.file);
  const lines = single ? [{ ...first, field: 'all fields' }] : custom;
  return (
    <ul className="route-sources">
      {lines.map((line) => (
        <li key={line.field}>
          <span className="route-source-field">{line.field}</span>{' '}
          <Tooltip content={line.file} decorative>
            <Badge variant="secondary" className="routes-layer">
              {line.source}
            </Badge>
          </Tooltip>
        </li>
      ))}
      {bundled ? (
        <li className="dim">{custom.length === 0 ? 'bundled' : 'other fields bundled'}</li>
      ) : null}
    </ul>
  );
}

async function fetchRoutes(): Promise<RoutesResponse> {
  const response = await fetch('/api/routes');
  const data = (await response.json()) as RoutesResponse & { error?: string };
  if (!response.ok) throw new Error(data.error ?? `Daemon responded with ${response.status}`);
  return data;
}

type TargetKind = 'screen' | 'widget';
type Layer = 'home' | 'project';

export interface FormState {
  readonly id: string;
  readonly path: string;
  readonly targetKind: TargetKind;
  readonly targetId: string;
  readonly navTitle: string;
  readonly navOrder: string;
  readonly navGroup: string;
  readonly enabled: boolean;
  readonly layer: Layer;
}

export const EMPTY_FORM: FormState = {
  id: '',
  path: '',
  targetKind: 'screen',
  targetId: '',
  navTitle: '',
  navOrder: '',
  navGroup: '',
  enabled: true,
  layer: 'home',
};

/**
 * Форма из строки таблицы — правка встроенного маршрута предзаполняет форму
 * его действующими значениями, а сохранение (Решение 11) кладёт их строкой
 * своего `id` в выбранный слой, не трогая встроенный файл поставки.
 *
 * Признак включённости берётся из самой строки, а не ставится в `true`:
 * отключённая строка правится той же формой, и снятая галочка обязана
 * пережить открытие формы — иначе включение обратно было бы единственным, что
 * форма умеет делать с отключённым маршрутом.
 */
function formFor(route: RouteRow | DisabledRouteRow, enabled: boolean): FormState {
  const target = route.target;
  const nav = route.nav;
  return {
    id: route.id,
    path: route.path ?? '',
    targetKind: target?.kind === 'widget' ? 'widget' : 'screen',
    targetId: target?.id ?? '',
    navTitle: nav?.title ?? '',
    navOrder: nav?.order === undefined ? '' : String(nav.order),
    navGroup: nav?.group ?? '',
    enabled,
    layer: 'home',
  };
}

const LAYER_FILE: Readonly<Record<Layer, string>> = {
  home: '~/.burnex/routes.yml',
  project: '.burnex/routes.yml',
};

export type RouteFormErrors = Partial<Record<'id' | 'path' | 'targetId' | 'navOrder', string>>;

/** Проверка формы до отправки — у каждого поля своя причина, а не одна строка над формой. */
export function validateRouteForm(form: FormState): RouteFormErrors {
  const errors: { -readonly [K in keyof RouteFormErrors]: string } = {};
  if (form.id.trim() === '') errors.id = 'An ID is required';
  if (form.path.trim() === '') errors.path = 'A path is required';
  else if (!form.path.trim().startsWith('/')) errors.path = 'A path starts with “/”';
  if (form.targetId.trim() === '') errors.targetId = 'A target is required';
  if (form.navOrder.trim() !== '' && !Number.isFinite(Number(form.navOrder))) errors.navOrder = 'Order is a number';
  return errors;
}

function routePayload(form: FormState): Record<string, unknown> {
  const nav: Record<string, unknown> = {};
  if (form.navTitle.trim() !== '') nav.title = form.navTitle.trim();
  if (form.navOrder.trim() !== '') nav.order = Number(form.navOrder);
  if (form.navGroup.trim() !== '') nav.group = form.navGroup.trim();
  return {
    id: form.id.trim(),
    path: form.path.trim(),
    target: form.targetKind === 'screen' ? { screen: form.targetId.trim() } : { widget: form.targetId.trim() },
    ...(Object.keys(nav).length > 0 ? { nav } : {}),
    // Признак пишется всегда, а не только когда он `false`: включённая
    // строка обязана перебивать `enabled: false` нижнего слоя, иначе
    // маршрут, отключённый однажды, витрина включить бы не смогла.
    enabled: form.enabled,
  };
}

async function saveRoute(form: FormState): Promise<void> {
  const response = await fetch('/api/routes', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ layer: form.layer, route: routePayload(form) }),
  });
  const data = (await response.json()) as { error?: string };
  if (!response.ok) throw new Error(data.error ?? `Daemon responded with ${response.status}`);
}

/** Цель строкой для человека: вид словом, идентификатор — моноширинным. */
function TargetText({ target }: { readonly target: { readonly kind: string; readonly id: string } | undefined }): JSX.Element {
  if (target === undefined) return <span className="dim">—</span>;
  return (
    <span className="routes-target">
      <span className="dim">{target.kind}</span> <Truncate text={target.id} mono maxWidth="14rem" />
    </span>
  );
}

function MenuCell({ nav }: { readonly nav: RouteDefinition['nav'] }): JSX.Element {
  if (nav === undefined) return <span className="dim">Not in menu</span>;
  return (
    <span className="routes-menu-cell">
      {nav.title === undefined ? null : <span>{nav.title}</span>}
      {nav.group === undefined ? null : <span className="dim">in {nav.group}</span>}
      {nav.order === undefined ? null : <span className="dim">#{nav.order}</span>}
    </span>
  );
}

type PackageFailure = NonNullable<RoutesResponse['packageFailures']>[number];

/**
 * Отказ маршрутов пакета со ссылкой на экран «Packages»: там виден весь
 * пакет — состав, статус и отказы прочих его ресурсов (`ui-packages-screen`).
 */
export function PackageFailureAlert({
  failure,
  navigate,
}: {
  readonly failure: PackageFailure;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  return (
    <Alert variant="destructive" className="route-alert">
      {failure.id === undefined ? `Package ${failure.packages.join(', ')}: routes excluded` : `Route ${failure.id} excluded`}:{' '}
      {failure.message}{' '}
      <TargetLink target={{ kind: 'screen', id: 'screen-packages' }} navigate={navigate}>
        Open Packages
      </TargetLink>
    </Alert>
  );
}

/**
 * Таблица маршрутов: действующие строки и следом отключённые — тут же, а не
 * спрятаны: маршрут, выключенный из витрины, иначе исчезал бы из перечня
 * совсем, и включить его обратно можно было бы только правкой файла руками
 * (`ui-routes`, Решение 12).
 */
export function RoutesTable({
  routes,
  disabled,
  onEdit,
  onEnable,
}: {
  readonly routes: readonly RouteRow[];
  readonly disabled: readonly DisabledRouteRow[];
  readonly onEdit: (route: RouteRow) => void;
  readonly onEnable: (route: DisabledRouteRow) => void;
}): JSX.Element {
  return (
    <Table sticky stack className="route-table">
      <TableHeader>
        <TableRow>
          <TableHead>Path</TableHead>
          <TableHead>Opens</TableHead>
          <TableHead>Menu</TableHead>
          <TableHead>Field sources</TableHead>
          <TableHead>
            <span className="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {routes.map((route) => (
          <TableRow key={route.id}>
            <TableCell>
              <code className="routes-path">{route.path}</code>
              {/* Идентификатор, совпавший с целью, повторял бы соседний столбец «Opens». */}
              {route.id === route.target?.id ? null : <div className="routes-id">{route.id}</div>}
            </TableCell>
            <TableCell data-label="Opens">
              <TargetText target={route.target} />
            </TableCell>
            <TableCell data-label="Menu">
              <MenuCell nav={route.nav} />
            </TableCell>
            <TableCell data-label="Sources">
              <FieldSources sources={route.sources} />
            </TableCell>
            <TableCell className="routes-actions">
              <Tooltip content={`Edit ${route.id}`} side="left" decorative>
                <Button variant="ghost" size="icon" aria-label={`Edit ${route.id}`} onClick={() => onEdit(route)}>
                  <Icon name="pencil" />
                </Button>
              </Tooltip>
            </TableCell>
          </TableRow>
        ))}
        {disabled.map((route) => (
          <TableRow key={`disabled:${route.id}`} className="route-row-disabled">
            <TableCell>
              {route.path === undefined ? <span className="dim">—</span> : <code className="routes-path">{route.path}</code>}
              <div className="routes-id">{route.id}</div>
            </TableCell>
            <TableCell data-label="Opens">
              <TargetText target={route.target} />
            </TableCell>
            <TableCell data-label="Menu">
              <StatusBadge kind="skipped" label="Disabled" size="sm" />
            </TableCell>
            <TableCell data-label="Sources">
              <span className="dim">disabled by </span>
              <Tooltip content={route.disabledBy.file} decorative>
                <Badge variant="secondary" className="routes-layer">
                  {sourceLabel(route.disabledBy)}
                </Badge>
              </Tooltip>
            </TableCell>
            <TableCell className="routes-actions">
              <Button variant="secondary" size="sm" onClick={() => onEnable(route)}>
                Enable
              </Button>
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

/** Форма строки маршрута окном: правка встроенной строки кладёт её `id` в выбранный слой, файл поставки не трогается. */
function RouteFormDialog({
  initial,
  editing,
  wasEnabled,
  onClose,
  onSaved,
}: {
  readonly initial: FormState;
  readonly editing: boolean;
  readonly wasEnabled: boolean;
  readonly onClose: () => void;
  readonly onSaved: (form: FormState) => void;
}): JSX.Element {
  const [form, setForm] = useState<FormState>(initial);
  const [errors, setErrors] = useState<RouteFormErrors>({});
  const [saveError, setSaveError] = useState<string | undefined>(undefined);
  const [saving, setSaving] = useState(false);
  const [confirmDisable, setConfirmDisable] = useState(false);

  const set = <K extends keyof FormState>(key: K, value: FormState[K]): void => {
    setForm((current) => ({ ...current, [key]: value }));
    if (key in errors) setErrors((current) => ({ ...current, [key]: undefined }));
  };

  const commit = (): void => {
    setSaving(true);
    setSaveError(undefined);
    saveRoute(form)
      .then(() => onSaved(form))
      .catch((error: Error) => {
        setSaveError(error.message);
        setConfirmDisable(false);
      })
      .finally(() => setSaving(false));
  };

  const submit = (event: FormEvent): void => {
    event.preventDefault();
    const found = validateRouteForm(form);
    setErrors(found);
    if (Object.keys(found).length > 0) return;
    // Выключение действующего маршрута убирает адрес из витрины — спрашивается отдельно.
    if (editing && wasEnabled && !form.enabled) {
      setConfirmDisable(true);
      return;
    }
    commit();
  };

  return (
    <Dialog open onOpenChange={(open) => (open || saving ? undefined : onClose())}>
      <DialogContent className="routes-dialog">
        <DialogHeader>
          <DialogTitle>{editing ? `Edit ${initial.id}` : 'New route'}</DialogTitle>
          <DialogDescription>
            {editing
              ? 'Saved under the same ID into the layer you pick; the bundled file is never touched.'
              : 'An address, what it opens and, optionally, its place in the menu.'}
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="route-form" noValidate>
          <Field label="ID" required error={errors.id} help={editing ? 'The row is matched by ID across layers.' : undefined}>
            <Input value={form.id} readOnly={editing} onChange={(event) => set('id', event.target.value)} />
          </Field>
          <Field label="Path" required error={errors.path} help="Segments starting with “:” become parameters.">
            <Input
              className="mono"
              value={form.path}
              placeholder="/my/path/:param"
              onChange={(event) => set('path', event.target.value)}
            />
          </Field>
          <div className="routes-form-row">
            <Field label="Opens" htmlFor="route-target-kind">
              <Select value={form.targetKind} onValueChange={(value) => set('targetKind', value as TargetKind)}>
                <SelectTrigger id="route-target-kind">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="screen">Screen</SelectItem>
                  <SelectItem value="widget">Widget</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            <Field label={form.targetKind === 'widget' ? 'Widget' : 'Screen ID'} required error={errors.targetId}>
              <Input
                className="mono"
                value={form.targetId}
                placeholder={form.targetKind === 'widget' ? 'project/id' : 'screen-id'}
                onChange={(event) => set('targetId', event.target.value)}
              />
            </Field>
          </div>
          <div className="routes-form-row">
            <Field label="Menu title" help="Empty — not in the menu unless a lower layer puts it there.">
              <Input value={form.navTitle} onChange={(event) => set('navTitle', event.target.value)} />
            </Field>
            <Field label="Menu group">
              <Input value={form.navGroup} placeholder="work" onChange={(event) => set('navGroup', event.target.value)} />
            </Field>
            <Field label="Order" error={errors.navOrder}>
              <Input inputMode="numeric" value={form.navOrder} onChange={(event) => set('navOrder', event.target.value)} />
            </Field>
          </div>
          <div className="routes-switch">
            <Switch
              id="route-enabled"
              checked={form.enabled}
              onCheckedChange={(checked) => set('enabled', checked)}
            />
            <label htmlFor="route-enabled">Enabled</label>
            <span className="routes-switch-help">A disabled route stops resolving its address.</span>
          </div>
          <Field
            label="Save to"
            htmlFor="route-layer"
            help="Home applies to every project on this machine; Project is committed with the repository."
          >
            <Select value={form.layer} onValueChange={(value) => set('layer', value as Layer)}>
              <SelectTrigger id="route-layer">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="home">Home — {LAYER_FILE.home}</SelectItem>
                <SelectItem value="project">Project — {LAYER_FILE.project}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          {saveError === undefined ? null : (
            <Alert variant="destructive" className="routes-save-error">
              {saveError}
            </Alert>
          )}
          <DialogFooter>
            <Button variant="secondary" disabled={saving} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={saving}>
              {saving ? 'Saving…' : 'Save route'}
            </Button>
          </DialogFooter>
        </form>
        <ConfirmDialog
          open={confirmDisable}
          onOpenChange={setConfirmDisable}
          title={`Disable ${form.id}?`}
          description={`The address ${form.path} stops opening and its menu item disappears. You can enable it again from this screen.`}
          confirmLabel="Disable route"
          variant="danger"
          busy={saving}
          onConfirm={commit}
        />
      </DialogContent>
    </Dialog>
  );
}

interface Editing {
  readonly form: FormState;
  readonly editing: boolean;
  readonly wasEnabled: boolean;
}

export interface RoutesEditorProps {
  /**
   * Перечень под причиной неразобранного адреса: своя шапка экрана там уже
   * есть («Page not found»), и таблица идёт разделом под ней.
   */
  readonly embedded?: boolean;
}

export function RoutesEditor({ embedded = false }: RoutesEditorProps): JSX.Element {
  const { navigate } = useRoute();
  const resource = useResource(fetchRoutes);
  const [editing, setEditing] = useState<Editing | undefined>(undefined);

  const newRoute = (
    <Button variant={embedded ? 'secondary' : 'primary'} onClick={() => setEditing({ form: EMPTY_FORM, editing: false, wasEnabled: true })}>
      <Icon name="plus" />
      New route
    </Button>
  );

  const header = embedded ? null : (
    <PageHeader
      title="Routes"
      description="Every address the dashboard resolves, what it opens, and which layer file each field comes from."
      actions={resource.data === undefined ? undefined : newRoute}
    />
  );

  const data = resource.data;
  let body: JSX.Element;
  if (data === undefined) {
    body =
      resource.error === undefined ? (
        <LoadingState label="Loading routes…" />
      ) : (
        <ErrorState title="Couldn't load routes" description={resource.error} onRetry={resource.reload} retrying={resource.reloading} />
      );
  } else {
    const disabled = data.disabled ?? [];
    const packageFailures = data.packageFailures ?? [];
    body = (
      <>
        {data.buildError === undefined ? null : (
          <Alert variant="destructive" className="route-alert">
            Route table was not rebuilt: {data.buildError}
          </Alert>
        )}
        {packageFailures.map((failure) => (
          <PackageFailureAlert key={`${failure.packages.join('+')}:${failure.id ?? ''}`} failure={failure} navigate={navigate} />
        ))}
        <Section
          title={embedded ? 'All routes' : 'Active routes'}
          count={data.routes.length}
          description={disabled.length === 0 ? undefined : `${disabled.length} disabled ${disabled.length === 1 ? 'route is' : 'routes are'} listed at the end.`}
          actions={embedded ? newRoute : undefined}
        >
          {data.routes.length === 0 && disabled.length === 0 ? (
            <EmptyState
              icon="route"
              className="routes-empty"
              title="No routes"
              description={
                <>
                  Nothing is declared in any layer. Add a route here or in <code>{LAYER_FILE.home}</code>.
                </>
              }
              action={newRoute}
            />
          ) : (
            <RoutesTable
              routes={data.routes}
              disabled={disabled}
              onEdit={(route) => setEditing({ form: formFor(route, true), editing: true, wasEnabled: true })}
              onEnable={(route) =>
                setEditing({
                  // Слой формы — тот, в котором лежит `enabled: false`: строка
                  // «включён» обязана лечь поверх той самой, что выключила.
                  form: { ...formFor(route, true), layer: route.disabledBy.layer === 'project' ? 'project' : 'home' },
                  editing: true,
                  wasEnabled: false,
                })
              }
            />
          )}
        </Section>
      </>
    );
  }

  return (
    <Page width="wide" className="routes-editor">
      {header}
      {body}
      {editing === undefined ? null : (
        <RouteFormDialog
          initial={editing.form}
          editing={editing.editing}
          wasEnabled={editing.wasEnabled}
          onClose={() => setEditing(undefined)}
          onSaved={(form) => {
            setEditing(undefined);
            toast({
              title: `Saved ${form.id}`,
              description: `Written to ${LAYER_FILE[form.layer]}.`,
              variant: 'success',
            });
            resource.reload();
          }}
        />
      )}
    </Page>
  );
}
