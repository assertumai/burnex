//! Разбор доводов команды — те же правила и те же отказы, что у `src/kernel/cli/args.ts`.

use indexmap::IndexMap;

use crate::Refusal;

/// Описание команды: позиционные доводы и флаги (`true` — логический, иначе строковый).
pub(crate) struct Spec {
    pub name: &'static str,
    pub description: &'static str,
    pub positional: &'static [&'static str],
    pub flags: &'static [(&'static str, bool, &'static str)],
}

const SPECS: &[Spec] = &[
    Spec {
        name: "decide",
        description: "принять решение по ожиданию прогона: burnex decide <run> <исход>",
        positional: &["run", "outcome"],
        flags: &[
            ("step", false, "адрес ожидающего шага (job или job/step) — обязателен при нескольких ожиданиях"),
            ("reason", false, "причина отклонения — обязательна для исхода с эффектом reject"),
            ("from", false, "точка перезапуска job[/step] — обязательна для исхода с эффектом restart"),
        ],
    },
    Spec { name: "diff", description: "сравнить два прогона по ключам шагов, промптам, контексту и деревьям", positional: &["run-a", "run-b"], flags: &[] },
    Spec {
        name: "apply",
        description: "наложить результат изолированного прогона на текущее дерево",
        positional: &["run"],
        flags: &[
            ("job", false, "наложить только результат этой работы"),
            ("lane", false, "наложить только результат этой дорожки, одним диффом"),
            ("force", true, "снять отказ в повторном наложении дорожки, чей записанный исход — «сведена»"),
        ],
    },
    Spec {
        name: "gc",
        description: "уборка: две отдельные цели — файлы прогонов (умолчание) и записи хранилища расхода (--stats); без ключей только отчёт",
        positional: &[],
        flags: &[
            ("older-than", false, "удалить прогоны (или, вместе с --stats, записи) старше этой длительности, например 30d"),
            ("stats", true, "снять записи хранилища расхода вместо файлов прогонов; --failed и --project действуют только с ним"),
            ("failed", true, "отбирать отказавшие прогоны — только вместе с --stats"),
            ("project", false, "ограничить отбор ключом проекта — только вместе с --stats"),
        ],
    },
    Spec {
        name: "assert-clean",
        description: "проверить чистоту каталога запуска и объявленных вложенных репозиториев (project.nested_repos), ничего не правя",
        positional: &[],
        flags: &[("allow", false, "пути, правки которых чистоту не нарушают, через запятую")],
    },
    Spec {
        name: "data",
        description: "опубликовать данные работы, видимые в витрине и подстановкой ${jobs.<работа>.data.<ключ>}: set|merge|get",
        positional: &["action", "key", "value"],
        flags: &[
            ("run", true, "поля прогона description и result вместо данных работы"),
            ("json", false, "merge: объект вида {\"ключ\": \"значение\"}, дописываемый поверх опубликованного"),
        ],
    },
    Spec {
        name: "render",
        description: "отрисовать проектный документ burnex:design-doc в офлайн-HTML или OpenSpec design.md: design",
        positional: &["what", "file"],
        flags: &[("format", false, "формат: html | openspec, обязателен"), ("out", false, "путь файла результата; без него — в stdout")],
    },
];

pub(crate) fn spec(command: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.name == command)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Flag {
    Text(String),
    Bool(bool),
}

#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub positional: Vec<String>,
    pub flags: IndexMap<String, Flag>,
}

impl Parsed {
    /// Значение строкового флага.
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.flags.get(name) {
            Some(Flag::Text(value)) => Some(value),
            _ => None,
        }
    }

    /// Поднят ли логический флаг.
    pub fn on(&self, name: &str) -> bool {
        self.flags.get(name) == Some(&Flag::Bool(true))
    }

    pub fn positional(&self, index: usize) -> Option<&str> {
        self.positional.get(index).map(String::as_str)
    }
}

/// Справка одной команды — подсказка отказа разбора.
fn usage(spec: &Spec) -> String {
    let args: Vec<String> = spec.positional.iter().map(|item| format!("<{item}>")).collect();
    let mut lines = vec![format!("  burnex {}{} — {}", spec.name, if args.is_empty() { String::new() } else { format!(" {}", args.join(" ")) }, spec.description)];
    lines.extend(spec.flags.iter().map(|(flag, _, description)| format!("      --{flag} — {description}")));
    lines.join("\n")
}

pub(crate) fn parse(spec: &Spec, args: &[String]) -> Result<Parsed, Refusal> {
    let mut parsed = Parsed::default();
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        index += 1;
        if !token.starts_with('-') {
            parsed.positional.push(token.clone());
            continue;
        }
        let (raw, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (token.as_str(), None),
        };
        // Одна или две черты в начале имени не различаются.
        let name = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-')).unwrap_or(raw);
        let Some((_, boolean, _)) = spec.flags.iter().find(|(flag, _, _)| *flag == name) else {
            return Err(Refusal::new(format!("Неизвестный флаг --{name} у команды {}", spec.name)).hint(usage(spec)));
        };
        if *boolean {
            if let Some(value) = inline.filter(|value| *value != "true" && *value != "false") {
                return Err(Refusal::new(format!("Флаг --{name} логический и не принимает значение {value}")));
            }
            parsed.flags.insert(name.to_string(), Flag::Bool(inline != Some("false")));
            continue;
        }
        let value = match inline {
            Some(value) => value.to_string(),
            None => match args.get(index).filter(|next| !next.starts_with('-')) {
                Some(next) => {
                    index += 1;
                    next.clone()
                }
                None => return Err(Refusal::new(format!("Флаг --{name} требует значения"))),
            },
        };
        parsed.flags.insert(name.to_string(), Flag::Text(value));
    }
    if parsed.positional.len() > spec.positional.len() {
        return Err(Refusal::new(format!("Команда {} принимает не больше {} позиционных аргументов, получено {}", spec.name, spec.positional.len(), parsed.positional.len())).hint(usage(spec)));
    }
    Ok(parsed)
}
