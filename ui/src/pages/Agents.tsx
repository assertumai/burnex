import { useEffect, useState, type JSX } from 'react';

import { MODEL_TIERS, type ModelTier, type ModelTierSelection } from '../../../src/parts/pipeline/config/modelTiers';
import {
  fetchModels, fetchPipelines, fetchSettings, saveSettings,
  type ModelOption, type ModelsForBackend, type ModelsResult, type PipelineView, type ProjectProfileView, type Settings,
  type SettingsPatch,
} from '../api';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  Card,
  Checkbox,
  Combobox,
  ErrorState,
  Field,
  Icon,
  Input,
  LoadingState,
  Page,
  PageHeader,
  SaveBar,
  Section,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Tooltip,
  Truncate,
  toast,
  type ComboboxOption,
} from '@burnex/ui';
import { AgentsPolicy } from './AgentsPolicy';
import { AgentsProfiles, profileDraftOf, profileDraftProblem, profilesPatch, type ProfileDraft } from './AgentsProfiles';
import './agents.css';

export type TierDraft = { model: string; effort: string };
export type AgentDraft = { defaultModel: string; modelTiers: Record<ModelTier, TierDraft> };

const TIER_NAME = /^[a-z][a-z0-9_-]*$/;

/**
 * Вкладки экрана — тот же закрытый перечень, что `values.tab` маршрута
 * `screen-agents` в `src/builtin/routes.yml` (`ui-agents-settings-merge`,
 * design.md Решение 1). Порядок — порядок кнопок.
 */
export const AGENT_TABS = ['default', 'profiles', 'backends', 'tiers', 'policy'] as const;
export type AgentTab = (typeof AGENT_TABS)[number];

/** Вкладка по параметру маршрута: пустое или неизвестное значение — Default. */
export function tabOf(param: string | undefined): AgentTab {
  return (AGENT_TABS as readonly string[]).includes(param ?? '') ? (param as AgentTab) : 'default';
}

export function orderedTierNames(names: readonly string[]): readonly string[] {
  const custom = [...new Set(names.filter((name) => !(MODEL_TIERS as readonly string[]).includes(name)))].sort(
    (left, right) => left.localeCompare(right),
  );
  return [...MODEL_TIERS, ...custom];
}

/** Четыре числа для области действия `defaults.model`, посчитанные по известным витрине пайплайнам. */
export interface ModelScope {
  /** Агентские шаги, которым модель назначит именно правка этого экрана. */
  readonly affected: number;
  /** Агентские шаги, объявившие модель сами (слой step/job/pipeline) — их правка не коснётся. */
  readonly unaffected: number;
  /** Агентские шаги, чью модель задаёт другой файл: проектный `.burnex/config.yml` либо плагин. */
  readonly overridden: number;
  /** Пайплайны, которые не разбираются: их шаги не сосчитаны ни в одну из групп. */
  readonly unparsed: number;
}

/**
 * Счёт складывается здесь, из ответа `/api/pipelines`, а не в `readSettings`
 * (`ui-effective-model`, design.md Решение 3): `defaults.model` — вопрос
 * конфигурации, размер области действия — вопрос пайплайнов.
 *
 * Слоя `config` для счёта мало: экран пишет только глобальный файл
 * (`src/parts/ui/settings.ts`), а значение того же слоя может прийти из
 * проектного `.burnex/config.yml` или от плагина — и там правка отсюда
 * проиграет ближнему слою. Различает их файл, победивший в проекте: карточка
 * шага несёт его, и сравнить с файлом настроек — единственный способ не
 * посчитать чужой шаг своим (docs/config.md, «Разрешение»).
 */
export function scopeOf(pipelines: readonly PipelineView[], settingsFile: string): ModelScope {
  let affected = 0;
  let unaffected = 0;
  let overridden = 0;
  let unparsed = 0;
  for (const pipeline of pipelines) {
    if (pipeline.error !== undefined) {
      unparsed += 1;
      continue;
    }
    for (const job of pipeline.jobs) {
      for (const step of job.steps) {
        const origin = step.modelOrigin;
        if (origin === undefined) continue;
        if (origin.layer === 'step' || origin.layer === 'job' || origin.layer === 'pipeline') unaffected += 1;
        else if (origin.layer !== 'config') affected += 1;
        else if (origin.file === settingsFile) affected += 1;
        else overridden += 1;
      }
    }
  }
  return { affected, unaffected, overridden, unparsed };
}

/** Бэкенд можно выбрать агентом: включён и либо подключён, либо отмечен к подключению этой же правкой. */
export function selectableAgent(
  backend: { readonly name: string; readonly enabled: boolean; readonly available: boolean },
  connect: ReadonlySet<string>,
): boolean {
  return backend.enabled && (backend.available || connect.has(backend.name));
}

/** У карточки есть действие «Connect»: бэкенд не подключён, а его адаптер поставляется с Burnex. */
export function connectOffered(backend: { readonly available: boolean; readonly plugin?: string }): boolean {
  return !backend.available && backend.plugin !== undefined;
}

/** Часть правки настроек про подключение: `connect` только при непустом множестве, прежнего `connectCodex` витрина не шлёт. */
export function connectPatch(connect: ReadonlySet<string>): Pick<SettingsPatch, 'connect'> {
  return connect.size === 0 ? {} : { connect: [...connect] };
}

/**
 * Причина недоступности распознавания — словами, как её видит пользователь.
 *
 * Текст CLI и текст исключения идут при подписи, а не голыми: без неё
 * непонятно, чей это текст и о чём он, а CLI, отказавший молча (ненулевой код
 * без единого байта вывода), оставил бы в карточке пустую строку — ни списка,
 * ни причины, ни следа того, что проба вообще была.
 */
export function unavailableReason(result: ModelsForBackend): string | undefined {
  switch (result.status) {
    case 'ok': return undefined;
    case 'unsupported': return 'This agent cannot list its models — type a model name';
    case 'not_installed': return `Command “${result.command}” not found`;
    case 'timeout': return 'The agent did not answer in time';
    case 'failed': return withText('The agent failed', result.message, 'without saying why');
    case 'unparsed': return 'The agent’s answer could not be parsed';
    case 'probe_error': return withText('Listing crashed', result.message, 'without explanation');
  }
}

/** Подпись причины и текст, который прислал не браузер: пустой текст не оставляет подпись голой. */
function withText(label: string, text: string, whenEmpty: string): string {
  const trimmed = text.trim();
  return trimmed === '' ? `${label} ${whenEmpty}` : `${label}: ${trimmed}`;
}

/**
 * Варианты поля модели: перечисленные CLI плюс те имена, которые уже стоят в
 * конфигурации, — модель по умолчанию и модели тиров. Перечень CLI заведомо
 * неполон (design.md, решение 4), и сохранённое значение обязано оставаться
 * выбираемым, а не только «custom».
 */
export function modelOptions(listed: readonly ModelOption[], configured: readonly (string | undefined)[]): readonly ComboboxOption[] {
  const options: ComboboxOption[] = listed.map((option) => ({
    value: option.name,
    ...(option.label === undefined ? {} : { label: option.label }),
    ...(
      option.title === undefined && option.defaultEffort === undefined
        ? {}
        : {
            description: [option.title, option.defaultEffort === undefined ? undefined : `default effort: ${option.defaultEffort}`]
              .filter((part): part is string => part !== undefined)
              .join(' · '),
          }
    ),
  }));
  const seen = new Set(options.map((option) => option.value));
  for (const name of configured) {
    const trimmed = name?.trim() ?? '';
    if (trimmed === '' || seen.has(trimmed)) continue;
    seen.add(trimmed);
    options.push({ value: trimmed, description: 'from configuration' });
  }
  return options;
}

export function effortOptions(
  listed: readonly ModelOption[],
  model: string,
  configured: string | undefined,
): readonly ComboboxOption[] {
  const selected = listed.find((option) => option.name === model.trim());
  const options: ComboboxOption[] = (selected?.efforts ?? []).map((effort) => ({
    value: effort.name,
    ...(effort.description === undefined ? {} : { description: effort.description }),
  }));
  const current = configured?.trim() ?? '';
  if (current !== '' && !options.some((option) => option.value === current)) {
    options.push({ value: current, description: 'from configuration' });
  }
  return options;
}

/** Значение не входит в перечень, который CLI сообщил для выбранной модели. */
export function isCustomValue(value: string, knownValues: readonly string[]): boolean {
  const trimmed = value.trim();
  return trimmed !== '' && !knownValues.includes(trimmed);
}

/** Доступ к пользовательским именам tier без наследования свойств Object.prototype. */
function ownValue<T>(record: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
}

export function tierSelectionPatch(
  original: ModelTierSelection | undefined,
  draft: TierDraft,
): { readonly model: string | null; readonly effort?: string | null } | undefined {
  const model = draft.model.trim();
  const effort = draft.effort.trim();
  if (model === '') return original === undefined ? undefined : { model: null };
  if (model === original?.model && effort === (original.effort ?? '')) return undefined;
  return { model, effort: effort || null };
}

export function tierDraftProblem(
  tierNames: readonly string[],
  originalTierNames: readonly string[],
  draft: Readonly<Record<string, AgentDraft>>,
): string | undefined {
  for (const tier of tierNames) {
    for (const agent of Object.values(draft)) {
      const selection = ownValue(agent.modelTiers, tier);
      if (selection !== undefined && selection.model.trim() === '' && selection.effort.trim() !== '') {
        return `Tier ${tier} needs a model before effort can be set`;
      }
    }
    if (!originalTierNames.includes(tier) &&
      !Object.values(draft).some((agent) => ownValue(agent.modelTiers, tier)?.model.trim())) {
      return `New tier ${tier} needs a model for at least one agent`;
    }
  }
  return undefined;
}

/**
 * Поле модели — Combobox со свободным вводом, а не закрытый список: перечень
 * неполон по устройству (design.md, решение 4), и запирать в нём выбор
 * значило бы сделать распознавание хуже свободного ввода (решение 8).
 * Набранное имя вне списка — обычное состояние, отмеченное бейджем `custom`.
 */
function ModelCombo({
  id,
  value,
  placeholder,
  options,
  knownValues,
  onChange,
}: {
  readonly id: string;
  readonly value: string;
  readonly placeholder: string;
  readonly options: readonly ComboboxOption[];
  readonly knownValues?: readonly string[];
  readonly onChange: (value: string) => void;
}): JSX.Element {
  const custom = isCustomValue(value.trim(), knownValues ?? options.map((option) => option.value));
  return (
    <div className="agent-combo">
      <Combobox
        id={id}
        mono
        allowCustom
        value={value}
        options={options}
        placeholder={placeholder}
        emptyText="No listed model matches — the typed name is used as is"
        onChange={onChange}
      />
      {custom ? (
        <Tooltip content="Not in the list the agent reported — saved as typed">
          <Badge variant="secondary" tabIndex={0}>
            custom
          </Badge>
        </Tooltip>
      ) : null}
    </div>
  );
}

/** Размер области действия `defaults.model` словами — по счёту `scopeOf`. */
function ScopeNote({
  pipelines,
  error,
  settingsFile,
}: {
  readonly pipelines: readonly PipelineView[] | undefined;
  readonly error: string | undefined;
  readonly settingsFile: string;
}): JSX.Element {
  // Отказ или пустой список — «пайплайнов не известно», а не ноль: ноль здесь
  // был бы неправдой, а не фактом (`ui-effective-model`, design.md Решение 3).
  if (error === undefined && pipelines === undefined) return <>Counting the steps it affects…</>;
  if (error !== undefined || pipelines === undefined || pipelines.length === 0) {
    return <>No pipelines are known, so the steps it affects cannot be counted.</>;
  }
  const scope = scopeOf(pipelines, settingsFile);
  return (
    <>
      Affects <b>{scope.affected}</b> step(s) of the known pipelines; <b>{scope.unaffected}</b> declare their own model
      {scope.overridden === 0 ? null : (
        <>
          , <b>{scope.overridden}</b> take it from a closer file (project or plugin)
        </>
      )}
      {scope.unparsed === 0 ? null : (
        <>
          , <b>{scope.unparsed}</b> pipeline(s) could not be parsed
        </>
      )}
      .
    </>
  );
}

/** Подпись вкладки с отметкой несохранённой правки: отметка — точка и слово для программы чтения. */
function TabLabel({ label, dirty }: { readonly label: string; readonly dirty: boolean }): JSX.Element {
  return (
    <>
      {label}
      {dirty ? (
        <>
          <span className="agents-tab-dot" aria-hidden="true" />
          <span className="sr-only"> (unsaved changes)</span>
        </>
      ) : null}
    </>
  );
}

/**
 * Экран «Agents» — все настройки агентов одним экраном с пятью вкладками
 * (`ui-agents-settings-merge`, `agent-profiles`): Default — агент, модель и
 * effort по умолчанию; Profiles — профили агентов;
 * Backends — бэкенды и исход перечисления их моделей; Tiers — общие уровни и
 * модели по агентам; Policy — `agent_policy` и выбор агента на пайплайн и шаг.
 *
 * Default, Profiles, Backends и Tiers правят один глобальный файл одним `PUT
 * /api/settings`, поэтому черновик и полоса сохранения у них общие и живут в
 * этом компоненте: смена вкладки меняет адрес, а не компонент, и черновик
 * переживает её (design.md Решение 4); вкладка с несохранённой правкой
 * отмечена точкой. Policy пишет другой маршрут и своими кнопками на запись —
 * полосы сохранения на ней нет. Отправляются только изменённые поля.
 */
export function Agents({
  tab,
  onSelectTab,
}: {
  readonly tab: AgentTab;
  /** Смена вкладки через адрес; `false` — маршрута к цели нет, и экран переключает вкладку сам. */
  readonly onSelectTab: (tab: AgentTab) => boolean;
}): JSX.Element {
  const [settings, setSettings] = useState<Settings>();
  const [draft, setDraft] = useState<Record<string, AgentDraft>>({});
  const [agent, setAgent] = useState('');
  const [model, setModel] = useState('');
  const [effort, setEffort] = useState('');
  const [tierNames, setTierNames] = useState<readonly string[]>(MODEL_TIERS);
  const [removedTiers, setRemovedTiers] = useState<readonly string[]>([]);
  const [newTier, setNewTier] = useState('');
  const [tierError, setTierError] = useState<string>();
  const [connect, setConnect] = useState<ReadonlySet<string>>(new Set());
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();
  const [loadError, setLoadError] = useState<string>();
  const [models, setModels] = useState<ModelsResult>();
  const [modelsError, setModelsError] = useState<string>();
  const [modelsBusy, setModelsBusy] = useState(true);
  const [pipelines, setPipelines] = useState<readonly PipelineView[]>();
  const [pipelinesError, setPipelinesError] = useState<string>();
  const [projectProfiles, setProjectProfiles] = useState<readonly ProjectProfileView[]>([]);
  const [profileDrafts, setProfileDrafts] = useState<readonly ProfileDraft[]>([]);
  // Вкладка без маршрута к цели: адрес не меняется, а экран всё же переключается.
  const [localTab, setLocalTab] = useState<AgentTab | undefined>(undefined);
  const activeTab = localTab ?? tab;

  const adopt = (data: Settings): void => {
    setSettings(data);
    setAgent(data.agent.value ?? '');
    setModel(data.model.value ?? '');
    setEffort(data.effort.value ?? '');
    setTierNames(orderedTierNames(data.modelTiers));
    setRemovedTiers([]);
    setConnect(new Set());
    setNewTier('');
    setTierError(undefined);
    setProfileDrafts((data.profiles ?? []).map(profileDraftOf));
    setDraft(Object.fromEntries(data.backends.map((backend) => [backend.name, {
      defaultModel: backend.defaultModel ?? '',
      modelTiers: Object.fromEntries(orderedTierNames(data.modelTiers).map((tier) => {
        const selection = ownValue(backend.modelTiers, tier);
        return [tier, { model: selection?.model ?? '', effort: selection?.effort ?? '' }];
      })),
    }])));
  };

  const loadSettings = (): void => {
    setLoadError(undefined);
    fetchSettings().then(adopt).catch((failure: Error) => setLoadError(failure.message));
  };

  // Один запрос на экран: Default считает по нему область действия модели,
  // Policy показывает по нему политику и записи выбора.
  const loadPipelines = (): void => {
    setPipelinesError(undefined);
    fetchPipelines()
      .then((data) => { setPipelines(data.pipelines); setProjectProfiles(data.projectProfiles ?? []); })
      .catch((failure: Error) => setPipelinesError(failure.message));
  };

  useEffect(() => {
    loadSettings();
    loadPipelines();
  }, []);

  // Списки — отдельным запросом (design.md, решение 5): пробы поднимают
  // дочерние процессы демона и могут занять секунды на агента, а страница уже
  // отрисована и правима по одним настройкам.
  //
  // `refresh` — не украшение: демон держит ответ пробы, пока жив, и держит его
  // одинаково для списка и для отказа. Без явного «перечислить заново»
  // пользователь, починивший причину (поставил агента, поправил `command`,
  // авторизовался), видел бы прежний отказ до перезапуска `burnex up`.
  const loadModels = (refresh = false): void => {
    setModelsBusy(true);
    setModelsError(undefined);
    if (refresh) setModels(undefined);
    fetchModels(refresh)
      .then((data) => {
        setModels(data);
        if (refresh) toast({ title: 'Model lists reloaded', variant: 'success' });
      })
      .catch((failure: Error) => setModelsError(failure.message))
      .finally(() => setModelsBusy(false));
  };

  // Один запрос на открытие страницы; дальше — только по кнопке.
  useEffect(() => loadModels(), []);

  const selectTab = (value: string): void => {
    const next = tabOf(value);
    setLocalTab(onSelectTab(next) ? undefined : next);
  };

  const reloadModels = (
    <Tooltip content="Ask every agent CLI for its model list again" decorative>
      <Button variant="ghost" onClick={() => loadModels(true)} disabled={modelsBusy}>
        <Icon name="refresh-cw" />
        {modelsBusy ? 'Listing models…' : 'Reload models'}
      </Button>
    </Tooltip>
  );

  const header = (
    <PageHeader
      title="Agents"
      description="Which agent and model run agent steps. Saved to your global config; project settings can override it."
      actions={settings === undefined || activeTab === 'policy' || activeTab === 'profiles' ? undefined : reloadModels}
    />
  );

  if (settings === undefined) {
    return (
      <Page>
        {header}
        {loadError === undefined ? (
          <LoadingState variant="form" rows={3} label="Loading agent settings…" />
        ) : (
          <ErrorState title="Couldn't load agent settings" description={loadError} onRetry={loadSettings} />
        )}
      </Page>
    );
  }

  const backendPatch: NonNullable<SettingsPatch['backends']> = Object.fromEntries(
    settings.backends.flatMap((backend) => {
      const next = draft[backend.name]!;
      const modelTiers = Object.fromEntries(tierNames.flatMap((tier) => {
        const change = tierSelectionPatch(
          ownValue(backend.modelTiers, tier),
          ownValue(next.modelTiers, tier) ?? { model: '', effort: '' },
        );
        return change === undefined ? [] : [[tier, change]];
      }));
      const defaultChanged = next.defaultModel.trim() !== (backend.defaultModel ?? '');
      if (!defaultChanged && Object.keys(modelTiers).length === 0) return [];
      return [[backend.name, {
        ...(defaultChanged ? { defaultModel: next.defaultModel.trim() || null } : {}),
        ...(Object.keys(modelTiers).length === 0 ? {} : { modelTiers }),
      }]];
    }),
  );
  const modelChanged = model.trim() !== (settings.model.value ?? '');
  const effortChanged = effort.trim() !== (settings.effort.value ?? '');
  const addedTiers = tierNames.filter((tier) => !settings.modelTiers.includes(tier));
  const profilePatch = profilesPatch(settings.profiles ?? [], profileDrafts);
  const defaultDirty = agent !== settings.agent.value || modelChanged || effortChanged;
  const backendsDirty = connect.size > 0;
  const tiersDirty = removedTiers.length > 0 || addedTiers.length > 0 || Object.keys(backendPatch).length > 0;
  const profilesDirty = profilePatch !== undefined;
  const dirty = defaultDirty || backendsDirty || tiersDirty || profilesDirty;
  const selected = settings.backends.find((backend) => backend.name === agent);
  const canSelect = selected !== undefined && selectableAgent(selected, connect);
  const draftProblem = tierDraftProblem(tierNames, settings.modelTiers, draft) ?? profileDraftProblem(profileDrafts);
  const blocked = draftProblem ?? (canSelect ? undefined : `Agent ${agent} is not available — connect it on the Backends tab`);
  const selectedDiscovery = models?.backends[agent];
  const selectedModels = selectedDiscovery?.status === 'ok' ? selectedDiscovery.models : [];
  const selectedModel = model.trim() || draft[agent]?.defaultModel.trim() || selected?.defaultModel || '';
  const selectedModelDefaultEffort = selectedModels.find((option) => option.name === selectedModel)?.defaultEffort;
  const globalEffortOptions = effortOptions(selectedModels, selectedModel, effort);

  const updateModel = (name: string, value: string, tier?: ModelTier, field: keyof TierDraft = 'model'): void => {
    setDraft((previous) => {
      const current = previous[name]!;
      return { ...previous, [name]: tier === undefined
        ? { ...current, defaultModel: value }
        : {
            ...current,
            modelTiers: {
              ...current.modelTiers,
              [tier]: { ...(ownValue(current.modelTiers, tier) ?? { model: '', effort: '' }), [field]: value },
            },
          } };
    });
  };

  const addTier = (): void => {
    const name = newTier.trim();
    if (!TIER_NAME.test(name)) {
      setTierError('Use lowercase letters, digits, hyphens or underscores; start with a letter.');
      return;
    }
    if (tierNames.includes(name)) {
      setTierError(`Tier ${name} already exists.`);
      return;
    }
    setTierNames(orderedTierNames([...tierNames, name]));
    setRemovedTiers((current) => current.filter((tier) => tier !== name));
    setDraft((previous) => Object.fromEntries(Object.entries(previous).map(([backend, value]) => [backend, {
      ...value,
      modelTiers: { ...value.modelTiers, [name]: ownValue(value.modelTiers, name) ?? { model: '', effort: '' } },
    }])));
    setNewTier('');
    setTierError(undefined);
  };

  const removeTier = (tier: string): void => {
    setTierNames((current) => current.filter((name) => name !== tier));
    if (settings.modelTiers.includes(tier)) {
      setRemovedTiers((current) => [...new Set([...current, tier])]);
    }
  };

  const submit = (): void => {
    setSaving(true);
    setError(undefined);
    saveSettings({
      ...(agent === settings.agent.value ? {} : { agent }),
      // Пустая модель — снятие значения (`null`), а не пустая строка: модель
      // тогда берётся у бэкенда, и записать вместо неё пустоту значило бы
      // сломать следующий прогон вместо возврата к умолчанию.
      ...(modelChanged ? { model: model.trim() || null } : {}),
      ...(effortChanged ? { effort: effort.trim() || null } : {}),
      ...connectPatch(connect),
      ...(removedTiers.length === 0 ? {} : { removeModelTiers: removedTiers }),
      ...(Object.keys(backendPatch).length === 0 ? {} : { backends: backendPatch }),
      ...(profilePatch === undefined ? {} : { profiles: profilePatch }),
    }).then((data) => {
      adopt(data);
      toast({ title: 'Agent settings saved', variant: 'success' });
    })
      .catch((failure: Error) => {
        setError(failure.message);
        toast({ title: 'Could not save agent settings', description: failure.message, variant: 'error' });
      })
      .finally(() => setSaving(false));
  };

  const toggleConnect = (name: string, on: boolean): void => {
    const next = new Set(connect);
    if (on) next.add(name);
    else next.delete(name);
    setConnect(next);
  };

  const defaultTab = (
    <Section
      title="Defaults for all projects"
      description={
        <>
          Used when a pipeline, job or step does not set <code>agent</code>, <code>model</code> or <code>effort</code>.
        </>
      }
    >
      <div className="agents-form">
        <Field label="Agent" help={settings.agent.source}>
          {/* Пустого пункта в списке нет: `defaults.agent` снятию не подлежит. */}
          <Select value={agent} onValueChange={setAgent}>
            <SelectTrigger id="default-agent">
              <SelectValue placeholder="Not set" />
            </SelectTrigger>
            <SelectContent>
              {settings.backends.map((backend) => (
                <SelectItem key={backend.name} value={backend.name} disabled={!selectableAgent(backend, connect)}>
                  {backend.name}
                  {!backend.available ? ' — plugin not connected' : !backend.enabled ? ' — disabled' : ''}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field
          label="Model"
          help={
            <>
              {settings.model.value === undefined
                ? `Not set — steps use the backend model${selected?.defaultModel === undefined ? '' : ` (${selected.defaultModel})`}. `
                : `${settings.model.source}. `}
              Only for steps that do not declare a model.{' '}
              <ScopeNote pipelines={pipelines} error={pipelinesError} settingsFile={settings.file} />
            </>
          }
        >
          <Input
            id="default-model"
            className="mono"
            value={model}
            placeholder={selected?.defaultModel ?? 'backend model'}
            onChange={(event) => setModel(event.target.value)}
          />
        </Field>

        <Field label="Effort" help={`${settings.effort.source}. Empty — the selected model and CLI choose.`} htmlFor="default-effort">
          <ModelCombo
            id="default-effort"
            value={effort}
            placeholder={selectedModelDefaultEffort === undefined ? 'model default' : `model default: ${selectedModelDefaultEffort}`}
            options={globalEffortOptions}
            knownValues={selectedModels.find((option) => option.name === selectedModel)?.efforts?.map((item) => item.name) ?? []}
            onChange={setEffort}
          />
        </Field>

        {settings.model.value === undefined ? null : (
          <Alert variant="warning" role="status" className="agent-model-warning">
            <AlertTitle>A global model overrides tiers</AlertTitle>
            <AlertDescription>
              <code>{settings.model.value}</code> ({settings.model.source}) takes precedence over tiers and per-agent
              models. Clear the Model field and save to remove it.
            </AlertDescription>
          </Alert>
        )}
      </div>
    </Section>
  );

  const backendsTab = (
    <Section
      title="Backends"
      count={settings.backends.length}
      description="The agent CLIs Burnex can run. Connect a bundled one to make it selectable."
    >
      <div className="backend-list">
        {settings.backends.map((backend) => {
          const discovery = models?.backends[backend.name];
          const reason = discovery === undefined
            ? (modelsError ?? 'Listing models…')
            : unavailableReason(discovery);
          return (
            <Card key={backend.name} className="backend-card">
              <div className="backend-card-head">
                <h3 className="backend-name">{backend.name}</h3>
                {backend.name === settings.agent.value ? <Badge variant="success">Default</Badge> : null}
                {!backend.available ? <Badge>Not connected</Badge> : !backend.enabled ? <Badge>Disabled</Badge> : null}
                {discovery?.status === 'ok' ? <span className="backend-meta">{discovery.models.length} models listed</span> : null}
              </div>
              <div className="backend-meta mono">$ {backend.command}</div>
              <div className="backend-meta">
                Model:{' '}
                {backend.defaultModel === undefined
                  ? 'the agent’s built-in model'
                  : (
                      <>
                        <span className="mono">{backend.defaultModel}</span> ({backend.defaultModelSource})
                      </>
                    )}
              </div>
              {reason === undefined || !backend.available ? null : <div className="backend-meta">{reason}</div>}
              {connectOffered(backend) ? (
                <Checkbox
                  className="backend-connect"
                  checked={connect.has(backend.name)}
                  onChange={(event) => toggleConnect(backend.name, event.target.checked)}
                  label={`Connect ${backend.name} on save`}
                  description={
                    <>
                      Adds the adapter shipped with Burnex. Install and sign in to the <code>{backend.command}</code> CLI
                      separately.
                    </>
                  }
                />
              ) : null}
            </Card>
          );
        })}
      </div>
    </Section>
  );

  const tierCard = (backend: Settings['backends'][number]): JSX.Element => {
    const discovery = models?.backends[backend.name];
    const listed: readonly ModelOption[] = discovery?.status === 'ok' ? discovery.models : [];
    const current = draft[backend.name]!;
    const options = modelOptions(listed, [
      backend.defaultModel,
      current.defaultModel,
      ...tierNames.map((tier) => ownValue(backend.modelTiers, tier)?.model),
    ]);
    const known = listed.map((option) => option.name);
    return (
      <Card key={backend.name} className="tier-card">
        <div className="backend-card-head">
          <h3 className="backend-name">{backend.name}</h3>
          {!backend.available ? <Badge>Not connected</Badge> : !backend.enabled ? <Badge>Disabled</Badge> : null}
          {discovery === undefined || discovery.status === 'ok' ? null : (
            <span className="backend-meta">{unavailableReason(discovery)}</span>
          )}
        </div>
        <Table stack className="tier-table">
          <TableHeader>
            <TableRow>
              <TableHead>Tier</TableHead>
              <TableHead>Model</TableHead>
              <TableHead>Effort</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow>
              <TableCell className="tier-name">Default</TableCell>
              <TableCell data-label="Model">
                <label className="sr-only" htmlFor={`agent-${backend.name}-model`}>
                  {backend.name} default model
                </label>
                <ModelCombo
                  id={`agent-${backend.name}-model`}
                  value={current.defaultModel}
                  placeholder="agent’s built-in model"
                  options={options}
                  knownValues={known}
                  onChange={(value) => updateModel(backend.name, value)}
                />
                {backend.defaultModel === undefined ? null : <div className="tier-source">{backend.defaultModelSource}</div>}
              </TableCell>
              <TableCell data-label="Effort" className="tier-na">—</TableCell>
            </TableRow>
            {tierNames.map((tier) => {
              const selection = ownValue(current.modelTiers, tier) ?? { model: '', effort: '' };
              const listedModel = listed.find((option) => option.name === selection.model.trim());
              const modelSource = ownValue(backend.modelTierSources, tier);
              const effortSource = ownValue(backend.modelTierEffortSources, tier);
              return (
                <TableRow key={tier}>
                  <TableCell className="tier-name mono">{tier}</TableCell>
                  <TableCell data-label="Model">
                    <label className="sr-only" htmlFor={`agent-${backend.name}-${tier}-model`}>
                      {backend.name} {tier} model
                    </label>
                    <ModelCombo
                      id={`agent-${backend.name}-${tier}-model`}
                      value={selection.model}
                      placeholder={current.defaultModel.trim() || 'default model'}
                      options={options}
                      knownValues={known}
                      onChange={(value) => updateModel(backend.name, value, tier, 'model')}
                    />
                    {modelSource === undefined ? null : <div className="tier-source">{modelSource}</div>}
                  </TableCell>
                  <TableCell data-label="Effort">
                    <label className="sr-only" htmlFor={`agent-${backend.name}-${tier}-effort`}>
                      {backend.name} {tier} effort
                    </label>
                    <ModelCombo
                      id={`agent-${backend.name}-${tier}-effort`}
                      value={selection.effort}
                      placeholder={listedModel?.defaultEffort === undefined ? 'model default' : `default: ${listedModel.defaultEffort}`}
                      options={effortOptions(listed, selection.model, selection.effort)}
                      knownValues={listedModel?.efforts?.map((item) => item.name) ?? []}
                      onChange={(value) => updateModel(backend.name, value, tier, 'effort')}
                    />
                    {effortSource === undefined ? null : <div className="tier-source">{effortSource}</div>}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </Card>
    );
  };

  const connected = settings.backends.filter((backend) => backend.available);
  const disconnected = settings.backends.filter((backend) => !backend.available);

  const tiersTab = (
    <>
      <Section
        title="Shared tiers"
        count={tierNames.length}
        description={
          <>
            Steps name a tier with <code>model_tier</code>; each agent maps it to a model and optional effort.
          </>
        }
      >
        <details className="learn-more">
          <summary>Learn more</summary>
          <p>
            <code>agent</code>, <code>model</code>, <code>effort</code> and <code>model_tier</code> are inherited
            independently: step → job → pipeline → settings. A tier selects its model and optional effort together. An
            explicit <code>model</code> disconnects the tier effort; an explicit <code>effort</code> wins. The dropdown
            lists what the agent’s CLI reports and is not exhaustive — a typed name is saved as is. Lists are read once and
            kept while the daemon runs; after installing an agent or changing its command, reload them.
          </p>
        </details>
        <div className="tier-list">
          {tierNames.map((tier) => (
            <span className="tier-chip" key={tier}>
              <span className="mono">{tier}</span>
              {(MODEL_TIERS as readonly string[]).includes(tier) ? null : (
                <Tooltip content={`Remove tier ${tier}`} decorative>
                  <Button variant="ghost" size="icon" className="tier-chip-remove" onClick={() => removeTier(tier)} aria-label={`Remove tier ${tier}`}>
                    <Icon name="x" size={14} />
                  </Button>
                </Tooltip>
              )}
            </span>
          ))}
        </div>
        <div className="tier-add">
          <Field label="New tier" error={tierError} help="A custom tier may be mapped only for the agents that need it.">
            <Input
              value={newTier}
              placeholder="review"
              className="mono"
              onChange={(event) => { setNewTier(event.target.value); setTierError(undefined); }}
              onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); addTier(); } }}
            />
          </Field>
          <Button variant="secondary" onClick={addTier}>
            <Icon name="plus" />
            Add tier
          </Button>
        </div>
      </Section>

      <Section title="Models per agent" description="Empty fields fall back to the agent’s default model.">
        <div className="tier-cards">{connected.map(tierCard)}</div>
        {disconnected.length === 0 ? null : (
          <details className="agents-more">
            <summary>
              {disconnected.length} more agent{disconnected.length === 1 ? '' : 's'} not connected
            </summary>
            <div className="tier-cards">{disconnected.map(tierCard)}</div>
          </details>
        )}
      </Section>
    </>
  );

  const discard = (): void => {
    adopt(settings);
    setError(undefined);
  };

  return (
    <Page>
      {header}
      <Tabs value={activeTab} onValueChange={selectTab}>
        <TabsList aria-label="Agent settings">
          <TabsTrigger value="default"><TabLabel label="Default" dirty={defaultDirty} /></TabsTrigger>
          <TabsTrigger value="profiles"><TabLabel label="Profiles" dirty={profilesDirty} /></TabsTrigger>
          <TabsTrigger value="backends"><TabLabel label="Backends" dirty={backendsDirty} /></TabsTrigger>
          <TabsTrigger value="tiers"><TabLabel label="Tiers" dirty={tiersDirty} /></TabsTrigger>
          <TabsTrigger value="policy">Policy</TabsTrigger>
        </TabsList>

        {/* Один `fieldset` на четыре вкладки одного файла: `disabled` на время записи
            гасит поля всех четырёх разом, а черновик живёт выше вкладок. */}
        <fieldset className="agent-settings" disabled={saving}>
          <TabsContent value="default">{defaultTab}</TabsContent>
          <TabsContent value="profiles">
            <AgentsProfiles
              settings={settings}
              drafts={profileDrafts}
              projectProfiles={projectProfiles}
              pipelines={pipelines}
              tiers={tierNames}
              onDrafts={setProfileDrafts}
              onOpenDefault={() => selectTab('default')}
            />
          </TabsContent>
          <TabsContent value="backends">{backendsTab}</TabsContent>
          <TabsContent value="tiers">{tiersTab}</TabsContent>
          {activeTab === 'policy' ? null : (
            <>
              {error === undefined ? null : (
                <Alert variant="destructive" className="agents-save-error">
                  <AlertTitle>Settings were not saved</AlertTitle>
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              )}
              <SaveBar
                dirty={dirty}
                busy={saving}
                onSave={submit}
                onDiscard={discard}
                blocked={blocked}
                note={
                  <>
                    Saved to <Truncate text={settings.file} mono className="agents-save-file" />
                  </>
                }
              />
            </>
          )}
        </fieldset>

        <TabsContent value="policy">
          <AgentsPolicy settings={settings} pipelines={pipelines} error={pipelinesError} onPipelines={setPipelines} onRetry={loadPipelines} />
        </TabsContent>
      </Tabs>
    </Page>
  );
}
