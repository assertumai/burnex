//! Выбор агента, модели и effort шага: слои документа и записи пользователя,
//! две политики старшинства. Правила те же, что в `document/agentChoice.ts`.

use std::collections::{BTreeSet, HashMap};

use burnex_base::Fault;

use crate::config::typed::{AgentPolicy, AgentProfile, AgentSelection, Config, DEFAULT_PROFILE, SelectionField, describe_known_agents};
use crate::model::{AgentOrigin, ChoiceOrigin, DroppedModel};

/// Слой, который может назвать агента, модель или effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layer {
    Step,
    Job,
    Pipeline,
    Config,
    PipelineAgents,
    StepAgents,
}

impl Layer {
    pub fn name(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::Job => "job",
            Self::Pipeline => "pipeline",
            Self::Config => "config",
            Self::PipelineAgents => "pipeline_agents",
            Self::StepAgents => "step_agents",
        }
    }

    /// Старшинство слоя при политике: больше — сильнее.
    pub fn rank(self, policy: AgentPolicy) -> u8 {
        match (policy, self) {
            (AgentPolicy::Force, Self::Config) => 1,
            (AgentPolicy::Force, Self::PipelineAgents) => 2,
            (AgentPolicy::Force, Self::StepAgents) => 3,
            (AgentPolicy::Force, Self::Pipeline) => 4,
            (AgentPolicy::Force, Self::Job) => 5,
            (AgentPolicy::Force, Self::Step) => 6,
            (AgentPolicy::Fallback, Self::Pipeline) => 1,
            (AgentPolicy::Fallback, Self::Config) => 2,
            (AgentPolicy::Fallback, Self::PipelineAgents) => 3,
            (AgentPolicy::Fallback, Self::Job) => 4,
            (AgentPolicy::Fallback, Self::Step) => 5,
            (AgentPolicy::Fallback, Self::StepAgents) => 6,
        }
    }

    fn is_entry(self) -> bool {
        matches!(self, Self::PipelineAgents | Self::StepAgents)
    }
}

/// Профиль, применённый слоем, и что именно он дал.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileUse {
    pub profile: AgentProfile,
    pub model: bool,
    pub effort: bool,
}

/// Профиль по имени. `default` собирается из `defaults.*`.
pub fn lookup_profile(config: &Config, name: &str) -> Option<AgentProfile> {
    if name != DEFAULT_PROFILE {
        return config.agents.get(name).cloned();
    }
    let base = if config.defaults.agent == DEFAULT_PROFILE { None } else { lookup_profile(config, &config.defaults.agent) };
    Some(AgentProfile {
        name: DEFAULT_PROFILE.to_string(),
        backend: base.as_ref().map_or_else(|| config.defaults.agent.clone(), |base| base.backend.clone()),
        model: config.defaults.model.clone().or_else(|| base.as_ref().and_then(|base| base.model.clone())),
        model_tier: if config.defaults.model.is_none() { base.as_ref().and_then(|base| base.model_tier.clone()) } else { None },
        effort: config.defaults.effort.clone().or_else(|| base.as_ref().and_then(|base| base.effort.clone())),
        context: base.as_ref().map(|base| base.context.clone()).unwrap_or_default(),
        file: base.map_or_else(|| "defaults.agent".to_string(), |base| base.file),
    })
}

/// Что слой объявляет сам.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayerDeclaration {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub tier: Option<String>,
    pub effort: Option<String>,
}

/// Раскрыть имя профиля в слое: агент становится бэкендом профиля, модель и
/// effort профиля заполняют то, чего слой не назвал.
pub fn apply_profile(config: &Config, layer: &LayerDeclaration) -> (LayerDeclaration, Option<ProfileUse>) {
    let Some(profile) = layer.agent.as_deref().and_then(|agent| lookup_profile(config, agent)) else { return (layer.clone(), None) };
    let fill_model = layer.model.is_none() && layer.tier.is_none() && (profile.model.is_some() || profile.model_tier.is_some());
    let fill_effort = layer.effort.is_none() && profile.effort.is_some();
    let applied = LayerDeclaration {
        agent: Some(profile.backend.clone()),
        model: if fill_model { profile.model.clone() } else { layer.model.clone() },
        tier: if fill_model { profile.model_tier.clone() } else { layer.tier.clone() },
        effort: if fill_effort { profile.effort.clone() } else { layer.effort.clone() },
    };
    (applied, Some(ProfileUse { profile, model: fill_model, effort: fill_effort }))
}

fn apply_entry_profile(config: &Config, entry: Option<&AgentSelection>) -> (Option<AgentSelection>, Option<ProfileUse>) {
    let Some(entry) = entry else { return (None, None) };
    let Some(agent) = &entry.agent else { return (Some(entry.clone()), None) };
    let value = |field: &Option<SelectionField>| field.as_ref().map(|field| field.value.clone());
    let (layer, used) = apply_profile(config, &LayerDeclaration { agent: Some(agent.value.clone()), model: value(&entry.model), tier: value(&entry.model_tier), effort: value(&entry.effort) });
    if used.is_none() {
        return (Some(entry.clone()), None);
    }
    let field = |value: Option<String>, own: &Option<SelectionField>| own.clone().or_else(|| value.map(|value| SelectionField { value, file: agent.file.clone() }));
    let applied = AgentSelection {
        agent: Some(SelectionField { value: layer.agent.unwrap_or_default(), file: agent.file.clone() }),
        model: field(layer.model, &entry.model),
        model_tier: field(layer.tier, &entry.model_tier),
        effort: field(layer.effort, &entry.effort),
    };
    (Some(applied), used)
}

/// Что документ объявляет выше шага: работа и пайплайн, уже сведённые.
#[derive(Debug, Clone, Default)]
pub struct DocumentChoice {
    pub agent: Option<String>,
    pub agent_layer: Option<Layer>,
    pub model: Option<String>,
    pub model_layer: Option<Layer>,
    pub effort: Option<String>,
    pub effort_layer: Option<Layer>,
    pub tier: Option<String>,
    /// `Job` либо `Pipeline`.
    pub tier_layer: Option<Layer>,
    pub job_declares_model: bool,
    pub job_profile: Option<ProfileUse>,
    pub pipeline_profile: Option<ProfileUse>,
}

/// Исход поля записи пользователя: победило либо уступило слою.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldOutcome {
    Won,
    LostTo(Layer),
}

/// Исходы полей одной записи: агент, модель, effort.
pub type EntryOutcome = [Option<FieldOutcome>; 3];

#[derive(Debug, Clone)]
pub struct AgentChoice {
    pub agent: String,
    pub profile: Option<AgentProfile>,
    pub agent_origin: AgentOrigin,
    pub model: Option<String>,
    pub model_origin: ChoiceOrigin,
    pub effort: Option<String>,
    pub effort_origin: ChoiceOrigin,
    pub pipeline_outcome: EntryOutcome,
    pub step_outcome: EntryOutcome,
}

pub struct ChoiceInput<'a> {
    pub config: &'a Config,
    pub step: LayerDeclaration,
    pub doc: &'a DocumentChoice,
    pub pipeline_entry: Option<&'a AgentSelection>,
    pub step_entry: Option<&'a AgentSelection>,
    /// Бэкенды, которым каталог цен приписывает модель.
    pub catalog_owners: &'a dyn Fn(&str) -> Result<BTreeSet<String>, Fault>,
}

#[derive(Clone)]
struct Candidate {
    layer: Layer,
    value: String,
    file: Option<String>,
}

#[derive(Clone)]
struct Pick {
    tier: bool,
    value: String,
    layer: Layer,
    file: Option<String>,
}

struct Bundle {
    tier: String,
    layer: Layer,
    file: Option<String>,
    effort: Option<String>,
}

struct Settled {
    model: Option<String>,
    origin: ChoiceOrigin,
    bundle: Option<Bundle>,
}

fn strongest(policy: AgentPolicy, candidates: Vec<Option<Candidate>>) -> Option<Candidate> {
    let mut best: Option<Candidate> = None;
    for candidate in candidates.into_iter().flatten() {
        if best.as_ref().is_none_or(|best| candidate.layer.rank(policy) > best.layer.rank(policy)) {
            best = Some(candidate);
        }
    }
    best
}

fn entry_field(layer: Layer, field: Option<&SelectionField>) -> Option<Candidate> {
    field.map(|field| Candidate { layer, value: field.value.clone(), file: Some(field.file.clone()) })
}

fn plain_origin(layer: Layer, file: Option<&String>) -> ChoiceOrigin {
    ChoiceOrigin { layer: layer.name().to_string(), file: layer.is_entry().then(|| file.cloned().unwrap_or_default()), ..ChoiceOrigin::default() }
}

/// Слой, которому принадлежит итог: у уровня — слой, назвавший уровень.
fn layer_of(origin: &ChoiceOrigin) -> Option<Layer> {
    let name = if origin.layer == "tier" { origin.tier_layer.as_deref()? } else { origin.layer.as_str() };
    [Layer::Step, Layer::Job, Layer::Pipeline, Layer::Config, Layer::PipelineAgents, Layer::StepAgents].into_iter().find(|layer| layer.name() == name)
}

pub fn resolve_agent_choice(input: ChoiceInput) -> Result<AgentChoice, Fault> {
    let ChoiceInput { config, doc, .. } = input;
    let policy = config.agent_policy;
    let rank = |layer: Layer| layer.rank(policy);

    let (step, step_use) = apply_profile(config, &input.step);
    let (pipeline_entry, pipeline_use) = apply_entry_profile(config, input.pipeline_entry);
    let (step_entry, step_entry_use) = apply_entry_profile(config, input.step_entry);
    let (config_layer, config_use) = if config.defaults.agent_from_user {
        apply_profile(config, &LayerDeclaration { agent: Some(config.defaults.agent.clone()), model: config.defaults.model.clone(), tier: None, effort: config.defaults.effort.clone() })
    } else {
        (LayerDeclaration { agent: None, model: config.defaults.model.clone(), tier: None, effort: config.defaults.effort.clone() }, None)
    };
    let mut profiles: HashMap<Layer, ProfileUse> = HashMap::new();
    for (layer, used) in [
        (Layer::Step, step_use),
        (Layer::Job, doc.job_profile.clone()),
        (Layer::Pipeline, doc.pipeline_profile.clone()),
        (Layer::Config, config_use),
        (Layer::PipelineAgents, pipeline_use),
        (Layer::StepAgents, step_entry_use),
    ] {
        if let Some(used) = used {
            profiles.insert(layer, used);
        }
    }
    let plain = |layer: Layer, value: &Option<String>| value.clone().map(|value| Candidate { layer, value, file: None });

    let agent_winner = strongest(
        policy,
        vec![
            plain(Layer::Step, &step.agent),
            doc.agent_layer.and_then(|layer| plain(layer, &doc.agent)),
            plain(Layer::Config, &config_layer.agent),
            entry_field(Layer::PipelineAgents, pipeline_entry.as_ref().and_then(|entry| entry.agent.as_ref())),
            entry_field(Layer::StepAgents, step_entry.as_ref().and_then(|entry| entry.agent.as_ref())),
        ],
    );
    let agent = agent_winner.as_ref().map_or_else(|| config.defaults.agent.clone(), |winner| winner.value.clone());
    let agent_profile = agent_winner.as_ref().and_then(|winner| profiles.get(&winner.layer));
    let agent_origin = match &agent_winner {
        None => AgentOrigin { layer: "config".to_string(), file: None, profile: None },
        Some(winner) => AgentOrigin {
            layer: winner.layer.name().to_string(),
            file: winner.layer.is_entry().then(|| winner.file.clone().unwrap_or_default()),
            profile: agent_profile.map(|used| used.profile.name.clone()),
        },
    };
    if let Some(used) = agent_profile.filter(|used| !config.backends.contains_key(&used.profile.backend)) {
        return Err(Fault::new(format!("Профиль {} называет бэкенд {}, которого нет среди бэкендов", used.profile.name, used.profile.backend))
            .file(Some(&used.profile.file))
            .at(Some(&format!("agents.{}.backend", used.profile.name)))
            .hint(describe_known_agents(&config.agents, config.backends.keys())));
    }
    let agent_from_user = agent_winner.as_ref().is_some_and(|winner| winner.layer == Layer::Config || winner.layer.is_entry());
    let backend = config.backends.get(&agent);
    let tier_of = |tier: &str| backend.and_then(|backend| backend.model_tiers.get(tier));
    let default_model = backend.and_then(|backend| backend.default_model.clone());

    let document_model = match (&step.model, &doc.model, doc.model_layer) {
        (Some(model), _, _) => Some(Pick { tier: false, value: model.clone(), layer: Layer::Step, file: None }),
        (None, Some(model), Some(layer)) => Some(Pick { tier: false, value: model.clone(), layer, file: None }),
        _ => None,
    };
    let document_tier = match (&step.tier, &doc.tier) {
        (Some(tier), _) => Some(Pick { tier: true, value: tier.clone(), layer: Layer::Step, file: None }),
        (None, Some(tier)) => Some(Pick { tier: true, value: tier.clone(), layer: doc.tier_layer.unwrap_or(Layer::Pipeline), file: None }),
        _ => None,
    };
    let document_level = (document_model.is_some() || document_tier.is_some()).then(|| {
        if step.model.is_some() || step.tier.is_some() {
            Layer::Step
        } else if doc.job_declares_model {
            Layer::Job
        } else {
            Layer::Pipeline
        }
    });
    let pick_of = |layer: Layer, entry: Option<&AgentSelection>| -> Option<Pick> {
        let entry = entry?;
        match (&entry.model, &entry.model_tier) {
            (Some(model), _) => Some(Pick { tier: false, value: model.value.clone(), layer, file: Some(model.file.clone()) }),
            (None, Some(tier)) => Some(Pick { tier: true, value: tier.value.clone(), layer, file: Some(tier.file.clone()) }),
            _ => None,
        }
    };
    let config_pick = match (&config_layer.model, &config_layer.tier) {
        (Some(model), _) => Some(Pick { tier: false, value: model.clone(), layer: Layer::Config, file: None }),
        (None, Some(tier)) => Some(Pick { tier: true, value: tier.clone(), layer: Layer::Config, file: None }),
        _ => None,
    };
    let mut user_winner: Option<Pick> = None;
    for pick in [config_pick, pick_of(Layer::PipelineAgents, pipeline_entry.as_ref()), pick_of(Layer::StepAgents, step_entry.as_ref())].into_iter().flatten() {
        let above = document_level.is_none_or(|level| rank(pick.layer) > rank(level));
        if above && user_winner.as_ref().is_none_or(|best| rank(pick.layer) > rank(best.layer)) {
            user_winner = Some(pick);
        }
    }

    let via_tier = |pick: &Pick, dropped: Option<DroppedModel>| -> Settled {
        let origin = ChoiceOrigin {
            layer: "tier".to_string(),
            backend: Some(agent.clone()),
            tier: Some(pick.value.clone()),
            tier_layer: Some(pick.layer.name().to_string()),
            file: pick.file.clone(),
            dropped,
            ..ChoiceOrigin::default()
        };
        match tier_of(&pick.value) {
            None => Settled { model: default_model.clone(), origin: ChoiceOrigin { fallback: true, ..origin }, bundle: None },
            Some(selection) => Settled {
                model: Some(selection.model.clone()),
                origin,
                bundle: Some(Bundle { tier: pick.value.clone(), layer: pick.layer, file: pick.file.clone(), effort: selection.effort.clone() }),
            },
        }
    };
    let via_model = |pick: &Pick| Settled { model: Some(pick.value.clone()), origin: plain_origin(pick.layer, pick.file.as_ref()), bundle: None };
    let via_backend_default = |dropped: Option<DroppedModel>| Settled {
        model: default_model.clone(),
        origin: match &default_model {
            Some(_) => ChoiceOrigin { layer: "backend".to_string(), backend: Some(agent.clone()), dropped, ..ChoiceOrigin::default() },
            None => ChoiceOrigin { layer: "none".to_string(), dropped, ..ChoiceOrigin::default() },
        },
        bundle: None,
    };

    let settled = if let Some(winner) = &user_winner {
        if winner.tier { via_tier(winner, None) } else { via_model(winner) }
    } else if let Some(model) = &document_model {
        let foreign = if agent_from_user {
            let mut owners = (input.catalog_owners)(&model.value)?;
            for (name, backend) in &config.backends {
                if backend.default_model.as_deref() == Some(&model.value) || backend.model_tiers.values().any(|selection| selection.model == model.value) {
                    owners.insert(name.clone());
                }
            }
            !owners.is_empty() && !owners.contains(&agent)
        } else {
            false
        };
        if !foreign {
            via_model(model)
        } else {
            let dropped = DroppedModel { model: model.value.clone(), layer: model.layer.name().to_string() };
            let tier = |layer: Layer, value: &Option<String>| value.clone().map(|value| Pick { tier: true, value, layer, file: None });
            let mut assigned: Vec<Pick> = [
                tier(Layer::Step, &step.tier),
                tier(doc.tier_layer.unwrap_or(Layer::Pipeline), &doc.tier),
                tier(Layer::Config, &config_layer.tier),
                pick_of(Layer::PipelineAgents, pipeline_entry.as_ref()),
                pick_of(Layer::StepAgents, step_entry.as_ref()),
            ]
            .into_iter()
            .flatten()
            .filter(|pick| pick.tier)
            .collect();
            assigned.sort_by_key(|pick| std::cmp::Reverse(rank(pick.layer)));
            match assigned.iter().find(|pick| tier_of(&pick.value).is_some()) {
                Some(pick) => via_tier(pick, Some(dropped)),
                None => via_backend_default(Some(dropped)),
            }
        }
    } else if let Some(tier) = &document_tier {
        match (&config_layer.model, policy) {
            (Some(model), AgentPolicy::Force) => via_model(&Pick { tier: false, value: model.clone(), layer: Layer::Config, file: None }),
            _ => via_tier(tier, None),
        }
    } else {
        via_backend_default(None)
    };
    let Settled { model, origin, bundle } = settled;
    let model_profile = layer_of(&origin).and_then(|layer| profiles.get(&layer)).filter(|used| used.model);
    let model_origin = ChoiceOrigin { profile: model_profile.map(|used| used.profile.name.clone()), ..origin };

    let effort_winner = strongest(
        policy,
        vec![
            plain(Layer::Step, &step.effort),
            doc.effort_layer.and_then(|layer| plain(layer, &doc.effort)),
            plain(Layer::Config, &config_layer.effort),
            entry_field(Layer::PipelineAgents, pipeline_entry.as_ref().and_then(|entry| entry.effort.as_ref())),
            entry_field(Layer::StepAgents, step_entry.as_ref().and_then(|entry| entry.effort.as_ref())),
        ],
    );
    // Effort уровня весит как слой, назвавший уровень, только у выбора пользователя.
    let bundle_rank = |bundle: &Bundle| if bundle.layer.is_entry() || bundle.layer == Layer::Config { rank(bundle.layer) } else { 0 };
    let winning_bundle = bundle.as_ref().filter(|bundle| bundle.effort.is_some() && effort_winner.as_ref().is_none_or(|winner| rank(winner.layer) < bundle_rank(bundle)));
    let (effort, effort_origin) = match (winning_bundle, &effort_winner) {
        (Some(bundle), _) => (
            bundle.effort.clone(),
            ChoiceOrigin {
                layer: "tier".to_string(),
                backend: Some(agent.clone()),
                tier: Some(bundle.tier.clone()),
                tier_layer: Some(bundle.layer.name().to_string()),
                file: bundle.file.clone(),
                profile: profiles.get(&bundle.layer).filter(|used| used.model).map(|used| used.profile.name.clone()),
                ..ChoiceOrigin::default()
            },
        ),
        (None, Some(winner)) => (
            Some(winner.value.clone()),
            ChoiceOrigin { profile: profiles.get(&winner.layer).filter(|used| used.effort).map(|used| used.profile.name.clone()), ..plain_origin(winner.layer, winner.file.as_ref()) },
        ),
        (None, None) => (None, ChoiceOrigin { layer: "none".to_string(), ..ChoiceOrigin::default() }),
    };

    let agent_layer = agent_winner.as_ref().map_or(Layer::Config, |winner| winner.layer);
    let final_model_layer = layer_of(&model_origin);
    let final_effort_layer = layer_of(&effort_origin);
    let outcome_for = |layer: Layer, entry: Option<&AgentSelection>| -> EntryOutcome {
        let Some(entry) = entry else { return [None; 3] };
        let judge = |winner: Option<Layer>| if winner == Some(layer) { FieldOutcome::Won } else { FieldOutcome::LostTo(winner.unwrap_or(Layer::Config)) };
        [
            entry.agent.is_some().then(|| judge(Some(agent_layer))),
            (entry.model.is_some() || entry.model_tier.is_some()).then(|| judge(final_model_layer)),
            entry.effort.is_some().then(|| judge(final_effort_layer)),
        ]
    };
    Ok(AgentChoice {
        pipeline_outcome: outcome_for(Layer::PipelineAgents, pipeline_entry.as_ref()),
        step_outcome: outcome_for(Layer::StepAgents, step_entry.as_ref()),
        profile: agent_profile.map(|used| used.profile.clone()),
        agent,
        agent_origin,
        model,
        model_origin,
        effort,
        effort_origin,
    })
}
