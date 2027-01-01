//! Шаг `review`: ревьюеры по нескольку разом, каждый в своей сессии, затем агрегатор со всеми
//! находками; в режиме `defend` между ними общие раунды защиты находок имплементатором.
//! Перенос `run/exec/reviewStep.ts`, `steps/review/participants.ts`, `steps/review/defend.ts`
//! и выбора защитника из `run/runner.ts`. Форк сессии имплементатора исполнитель не ведёт.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Result, bail};
use burnex_document::lint::tree_key;
use burnex_document::model::{ImplementerRef, Job, Participant, Predicate, Step, StepBody};
use burnex_document::strategy::describe_strategy_unresolved;
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::panel::{AGGREGATOR, Branch, DEFENDER, Defense, Dialect, Panel, Seat, Side, Turn, TurnView, agent_label, join_parts, packaged_schema, participant_session, pool, read_schema, text, turn_attempts};
use crate::step::{Performed, Place};
use crate::{Engine, backend};

/// Журнал защиты в каталоге шага.
const DEFENSE_FILE: &str = "defense.ndjson";
const DEFAULT_DEFEND_ROUNDS: u32 = 2;
const SEVERITIES: [&str; 4] = ["critical", "major", "minor", "info"];

const FINDINGS_INSTRUCTION: &str = "## Форма ответа\n\nТы — один из независимых ревьюеров. Отдай находки структурой по схеме находок:\n`summary` — короткий итог ревью, `findings` — список находок\n`{ severity, title, location, detail, suggestion }`, где `severity` — critical, major, minor или info,\nа `location` и `suggestion` — null, если указать нечего. Пустой список — тоже ответ.\nФайлы не правь: шаг review — про чтение.";

const AGGREGATOR_ROLE: &str = "## Твоя роль\n\nТы — агрегатор ревью. Сведи находки ревьюеров: объедини повторы, отбрось необоснованное,\nвзвесь серьёзность и вынеси итог строго по схеме выхода шага. Файлы не правь.";

const DEFEND_AGGREGATOR_ROLE: &str = "## Твоя роль\n\nТы — агрегатор ревью. Находки уже прошли защиту у имплементатора:\n- `accepted` включи в итог: повторы можно объединить, понизить серьёзность — только с объяснением;\n- `withdrawn` не включай;\n- `contested` реши сам, взвесив доводы ревьюера и защитника.\nВынеси итог строго по схеме выхода шага. Файлы не правь.";

const DEFENSE_FORM: &str = "## Форма ответа\n\nОтветь одним ходом по схеме защиты:\n- `text` — общий довод хода;\n- `responses` — ровно по одному ответу на каждую открытую находку всех ревьюеров из этого промпта: `finding` — её id,\n  `stance` — `accept` (находка верна), `dispute` (неверна) или `clarify` (верна не так, как сказано),\n  `text` — довод, `evidence` — ссылка на код или факт (`файл:строка`, выдержка) либо null.\n\nПринимай только то, что подтверждается кодом: согласие с неверной находкой уводит в итог лишнюю правку,\nа оспаривать верное без доказательства бессмысленно — спорное решит агрегатор по доводам обеих сторон.\nНовых находок не заводи: ты не ревьюер. Файлы не правь: шаг review — про чтение.";

const REBUTTAL_FORM: &str = "## Форма ответа\n\nОтветь одним ходом по схеме возражения:\n- `text` — общий довод хода;\n- `responses` — ровно по одному ответу на каждую открытую находку из этого промпта: `finding` — её id,\n  `stance` — `maintain` (находка остаётся как есть), `withdraw` (снимаешь её) или `revise` (остаётся с другой\n  серьёзностью), `text` — довод, `severity` — новая серьёзность при `revise` (critical, major, minor, info), иначе null.\n\nСнимай находку, только если довод защитника её действительно опровергает; держись своей области ревью.\nФайлы не правь.";

/// Задание ревьюера: задача шага, затем его `focus`.
fn reviewer_task(prompt: &str, reviewer: &Participant) -> String {
    join_parts(vec![Some(prompt.to_string()), reviewer.focus.as_ref().map(|focus| format!("## Твой фокус ревью\n\n{focus}"))])
}

/// Находки ревьюера из его выхода по схеме находок: id `<ревьюер>.<n>` в порядке выхода.
fn findings_of(reviewer: &str, structured: &Value) -> Vec<Value> {
    let Some(list) = structured["findings"].as_array() else { return Vec::new() };
    list.iter()
        .enumerate()
        .map(|(index, entry)| {
            let severity = entry["severity"].as_str().filter(|severity| SEVERITIES.contains(severity)).unwrap_or("info");
            json!({ "kind": "finding", "id": format!("{reviewer}.{}", index + 1), "by": reviewer, "severity": severity, "title": text(entry, "title"), "location": entry["location"].as_str(), "detail": text(entry, "detail"), "suggestion": entry["suggestion"].as_str() })
        })
        .collect()
}

/// Схема проверки хода: встроенная схема плюс то, что статической схемой не выразить, —
/// ответы покрывают ровно открытые находки, каждая по разу; у ревьюера `revise` требует новую серьёзность.
fn turn_check_schema(engine_root: &str, kind: &str, open: &[String]) -> Result<Value> {
    let mut base = read_schema(&packaged_schema(engine_root, if kind == "defense" { "review-defense" } else { "review-rebuttal" }))?;
    let responses = &mut base["properties"]["responses"];
    responses["minItems"] = json!(open.len());
    responses["maxItems"] = json!(open.len());
    responses["items"]["properties"]["finding"] = json!({ "type": "string", "enum": open });
    if kind == "rebuttal" {
        responses["items"]["if"] = json!({ "properties": { "stance": { "const": "revise" } }, "required": ["stance"] });
        responses["items"]["then"] = json!({ "properties": { "severity": { "type": "string", "enum": SEVERITIES } } });
    }
    responses["allOf"] = open.iter().map(|id| json!({ "contains": { "properties": { "finding": { "const": id } }, "required": ["finding"] } })).collect();
    Ok(base)
}

/// Кто защищает — для запроса агрегатора.
fn describe_defender(record: &Value) -> String {
    let who = agent_label(text(record, "agent"), record["model"].as_str());
    let implementer = text(record, "implementer");
    match text(record, "mode") {
        "resume" => format!("Защитник — сама сессия имплементатора `{implementer}` ({who}): он писал этот код."),
        "fork" => {
            let why = if record["reason"] == "reused" { "сессия принадлежит исходному прогону" } else { "сессию может продолжить другой шаг" };
            format!("Защитник — форк сессии имплементатора `{implementer}` ({who}; {why}): он писал этот код.")
        }
        _ => {
            let why = match record["reason"].as_str().unwrap_or("no_implementer") {
                "other_tree" => format!("шаг имплементатора `{implementer}` исполнялся в другом рабочем дереве, и его сессию отсюда не продолжить"),
                "no_session" => format!("у шага имплементатора `{implementer}` нет сессии, которую можно продолжить"),
                "no_fork" => format!("сессию имплементатора `{implementer}` нельзя продолжить на месте, а его бэкенд не умеет форк"),
                "no_schema" => format!("бэкенд имплементатора `{implementer}` не умеет ответ по схеме"),
                _ => "шаг не назвал имплементатора".to_string(),
            };
            format!("Защитник — свежий агент ({who}), не автор кода: {why}.")
        }
    }
}

/// Подпись защитника в запросе ревьюера.
fn defender_signature(record: &Value) -> String {
    let who = agent_label(text(record, "agent"), record["model"].as_str());
    match text(record, "mode") {
        "resume" => format!("Защитник — сессия имплементатора `{}` ({who})", text(record, "implementer")),
        "fork" => format!("Защитник — форк сессии имплементатора `{}` ({who})", text(record, "implementer")),
        _ => format!("Защитник — свежий агент ({who})"),
    }
}

/// Подпись ревьюера в запросе защитника: id, агент, модель и фокус.
fn reviewer_signature(reviewer: &Participant) -> String {
    let focus = reviewer.focus.as_ref().map_or_else(String::new, |focus| format!(", фокус: {focus}"));
    format!("— Ревьюер `{}` ({}){focus}", reviewer.id, agent_label(&reviewer.agent, reviewer.model.as_deref()))
}

fn was(finding: &Value, severity: &str) -> String {
    if severity == text(finding, "severity") { String::new() } else { format!(" (было {})", text(finding, "severity")) }
}

fn describe_finding(finding: &Value, severity: Option<&str>) -> String {
    let severity = severity.unwrap_or_else(|| text(finding, "severity"));
    let lines = [
        Some(format!("### {} — {severity}{}: {}", text(finding, "id"), was(finding, severity), text(finding, "title"))),
        finding["location"].as_str().map(|location| format!("Место: {location}")),
        Some(text(finding, "detail")).filter(|detail| !detail.is_empty()).map(str::to_string),
        finding["suggestion"].as_str().map(|suggestion| format!("Предложение: {suggestion}")),
    ];
    lines.into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

/// Ответ хода по одной находке — строка переписки.
fn describe_response(from: &str, round: &Value, response: &Value) -> String {
    let who = if from == DEFENDER { "защитник".to_string() } else { format!("ревьюер `{from}`") };
    let (stance, said) = (text(response, "stance"), text(response, "text"));
    // Ответ защитника несёт `evidence`, ответ ревьюера — `severity`.
    if response.get("evidence").is_some() {
        let evidence = response["evidence"].as_str().map_or_else(String::new, |evidence| format!("\n  Доказательство: {evidence}"));
        return format!("- раунд {round}, {who}: **{stance}** — {said}{evidence}");
    }
    let severity = response["severity"].as_str().filter(|_| stance == "revise").map_or_else(String::new, |severity| format!(" → {severity}"));
    format!("- раунд {round}, {who}: **{stance}{severity}** — {said}")
}

/// Сорванный ход — строка переписки вместо ответов.
fn describe_missing(message: &Value) -> Option<String> {
    let from = text(message, "from");
    let who = if from == DEFENDER { "защитника".to_string() } else { format!("ревьюера `{from}`") };
    if message["invalid"] == true {
        return Some(format!("- раунд {}: ход {who} дважды не прошёл схему — ответа нет", message["round"]));
    }
    message["failure"].as_str().map(|failure| format!("- раунд {}: ход {who} сорвался — {failure}", message["round"]))
}

fn responses(message: &Value) -> impl Iterator<Item = &Value> {
    message["responses"].as_array().into_iter().flatten()
}

/// Переписка по одной находке, в порядке ходов.
fn finding_thread(id: &str, messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| match describe_missing(message) {
            Some(missing) => vec![missing],
            None => responses(message).filter(|response| response["finding"] == id).map(|response| describe_response(text(message, "from"), &message["round"], response)).collect(),
        })
        .collect()
}

/// Реплики, касающиеся находок `ids`: ходы защитника с ответами только по ним и ходы ревьюера,
/// которому они принадлежат. Ревьюер видит свою часть переписки, а не чужие споры.
fn messages_about(ids: &HashSet<&str>, owner: &str, messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|message| {
            if message["from"] == DEFENDER {
                let mut own = message.clone();
                own["responses"] = responses(message).filter(|response| ids.contains(text(response, "finding"))).cloned().collect();
                return Some(own);
            }
            (message["from"] == owner).then(|| message.clone())
        })
        .collect()
}

/// Вся переписка с общим текстом каждого хода — тем, кто её не помнит.
fn describe_thread(findings: &[Value], messages: &[Value]) -> String {
    let blocks = messages.iter().map(|message| {
        if let Some(missing) = describe_missing(message) {
            return missing;
        }
        let from = text(message, "from");
        let who = if from == DEFENDER { "Защитник".to_string() } else { format!("Ревьюер `{from}`") };
        let said = message["parts"].as_array().into_iter().flatten().map(|part| text(part, "text")).collect::<Vec<_>>().join("\n").trim().to_string();
        let answers: Vec<String> = responses(message)
            .map(|response| {
                let line = describe_response(from, &message["round"], response);
                format!("- {}, {}", text(response, "finding"), line.strip_prefix("- ").unwrap_or(&line))
            })
            .collect();
        join_parts(vec![Some(format!("#### {} — {who}, раунд {}", text(message, "messageId"), message["round"])), Some(said), Some(answers.join("\n"))])
    });
    std::iter::once(format!("### Находки\n\n{}", findings.iter().map(|finding| describe_finding(finding, None)).collect::<Vec<_>>().join("\n\n"))).chain(blocks).collect::<Vec<_>>().join("\n\n")
}

fn severity_of<'s>(severities: &'s IndexMap<String, String>, finding: &'s Value) -> &'s str {
    severities.get(text(finding, "id")).map_or_else(|| text(finding, "severity"), String::as_str)
}

/// Открытые находки с ответами предыдущего хода по каждой.
fn describe_open(open: &[Value], severities: &IndexMap<String, String>, last: Option<&Value>) -> String {
    open.iter()
        .map(|finding| {
            let head = describe_finding(finding, Some(severity_of(severities, finding)));
            match last.and_then(|last| responses(last).find(|response| response["finding"] == finding["id"]).map(|answer| (last, answer))) {
                Some((last, answer)) => format!("{head}\n\n{}", describe_response(text(last, "from"), &last["round"], answer)),
                None => head,
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Кто защищает: решение принято один раз до раундов.
struct DefenderChoice {
    /// Первая строка `defense.ndjson`.
    record: Value,
    /// Агент защитника: имплементатора у `resume`, `defender` стратегии у `fresh`.
    participant: Participant,
    /// Текстовый выход шага имплементатора — свежему защитнику, если он есть.
    implementer_text: Option<String>,
}

/// Шаг `review` в исполнении: его поля и то, чем он идёт.
struct Review<'r, 'p, 'e> {
    panel: &'r Panel<'p, 'e>,
    prompt: &'r str,
    aggregator: &'r Participant,
    reviewers: &'r [Participant],
    choice: Option<&'r DefenderChoice>,
}

impl Review<'_, '_, '_> {
    /// Запрос хода защитника: один ход на открытые находки всех ревьюеров. Сессии имплементатора —
    /// комментарий ревью к её работе: задание она помнит. Свежий защитник в первом ходе получает
    /// задание шага, текстовый выход имплементатора и указания стратегии. Возобновлённой сессии
    /// в следующих раундах уходят только ответы ревьюеров; без сессии каждый ход несёт всю переписку.
    fn defender_prompt_of(&self, choice: &DefenderChoice, turn: &TurnView, sides: &[Side]) -> String {
        let (round, resumed) = (turn.round, turn.resumed);
        let defender = &choice.record;
        let author = defender["mode"] != "fresh";
        let first = round == 1 || !resumed;
        let fresh_task = !author && first;
        let step_id = &self.panel.step().common.id;
        let intro = match (author, first) {
            (true, true) => format!("Ревью вашей работы — шаг {step_id}. Код не правьте: шаг только читает, исправления сделают следующие шаги.\nЕсли выше в диалоге есть реплики прежнего захода этого ревью, они недействительны.\nЗащитите решения, где находка неверна, и признайте ошибку, где она права."),
            (true, false) => "Ревьюеры ответили на ваши доводы. Ответьте на каждую открытую находку.".to_string(),
            (false, true) => "Ты защищаешь код на ревью вместо его автора. Разберись в коде и ответь на каждую находку ревьюеров. Файлы не правь.".to_string(),
            (false, false) => "Ревьюеры ответили на твои доводы. Ответь на каждую открытую находку.".to_string(),
        };
        let open: Vec<&str> = sides.iter().flat_map(|side| side.open.iter().map(|finding| text(finding, "id"))).collect();
        let blocks: Vec<String> = sides
            .iter()
            .map(|side| {
                if round == 1 {
                    return join_parts(vec![Some(reviewer_signature(side.who)), Some(describe_open(&side.open, turn.severities, None))]);
                }
                let last = turn.messages.iter().rfind(|message| message["from"] == side.who.id.as_str());
                if !resumed {
                    return join_parts(vec![Some(reviewer_signature(side.who)), Some(describe_open(&side.open, turn.severities, last))]);
                }
                // Находки сессия уже видела: только позиция, довод и серьёзность.
                let answers = side.open.iter().map(|finding| {
                    let severity = severity_of(turn.severities, finding);
                    let head = format!("#### {} — {severity}{}", text(finding, "id"), was(finding, severity));
                    match last.and_then(|last| responses(last).find(|response| response["finding"] == finding["id"]).map(|answer| (last, answer))) {
                        Some((last, answer)) => Some(format!("{head}\n{}", describe_response(text(last, "from"), &last["round"], answer))),
                        None => Some(head),
                    }
                });
                join_parts(std::iter::once(Some(reviewer_signature(side.who))).chain(answers).collect())
            })
            .collect();
        let all: Vec<Value> = sides.iter().flat_map(|side| side.items.iter().cloned()).collect();
        let report = choice.implementer_text.as_deref().map(str::trim).filter(|report| fresh_task && !report.is_empty());
        join_parts(vec![
            fresh_task.then(|| self.prompt.to_string()),
            report.map(|report| format!("## Отчёт имплементатора `{}`\n\n{report}", text(defender, "implementer"))),
            choice.participant.prompt.as_ref().filter(|_| fresh_task).map(|guidance| format!("## Указания стратегии\n\n{guidance}")),
            Some(format!("## Защита на ревью — раунд {round}\n\n{intro}\n\nОткрытые находки: {}", open.join(", "))),
            (round > 1 && !resumed).then(|| format!("## Переписка защиты\n\n{}", describe_thread(&all, turn.messages))),
            Some(format!("## {}\n\n{}", if round == 1 { "Находки ревьюеров" } else { "Ответы ревьюеров" }, blocks.join("\n\n"))),
            Some(DEFENSE_FORM.to_string()),
        ])
    }

    /// Запрос агрегатора без защиты: задача шага, находки каждого ревьюера с его `id` и `focus`
    /// (либо отметка, что находок нет, и причина), дополнение стратегии и роль.
    fn aggregator_prompt(&self, findings: &[Result<&Value, String>]) -> String {
        let blocks: Vec<String> = self
            .reviewers
            .iter()
            .zip(findings)
            .map(|(reviewer, entry)| {
                let focus = reviewer.focus.as_ref().map_or_else(String::new, |focus| format!("\n\nФокус: {focus}"));
                match entry {
                    Err(failure) => format!("### Ревьюер `{}` не дал находок: {failure}{focus}", reviewer.id),
                    Ok(found) => format!("### Ревьюер `{}`{focus}\n\n```json\n{}\n```", reviewer.id, serde_json::to_string_pretty(found).unwrap_or_default()),
                }
            })
            .collect();
        join_parts(vec![Some(self.prompt.to_string()), Some(format!("## Находки ревьюеров\n\n{}", blocks.join("\n\n"))), self.aggregator.prompt.as_ref().map(|guidance| format!("## Указания стратегии\n\n{guidance}")), Some(AGGREGATOR_ROLE.to_string())])
    }
}

impl Dialect for Review<'_, '_, '_> {
    fn defender_prompt(&self, turn: &TurnView, sides: &[Side]) -> String {
        self.choice.map_or_else(String::new, |choice| self.defender_prompt_of(choice, turn, sides))
    }

    /// Запрос хода ревьюера. Его сессия — та же, что у независимого ревью: возобновлённой уходят
    /// ответы защитника по его открытым находкам. Без сессии — его задание и его часть переписки.
    fn rebuttal_prompt(&self, turn: &TurnView, side: &Side) -> String {
        let ids: HashSet<&str> = side.items.iter().map(|finding| text(finding, "id")).collect();
        let own = messages_about(&ids, &side.who.id, turn.messages);
        let last = own.iter().rfind(|message| message["from"] == DEFENDER);
        let defender = self.choice.map(|choice| defender_signature(&choice.record)).unwrap_or_default();
        join_parts(vec![
            (!turn.resumed).then(|| reviewer_task(self.prompt, side.who)),
            Some(format!("## Защита находок — раунд {}\n\nТы — ревьюер `{}`. {defender} ответил на твои находки: ответь на каждую открытую.", turn.round, side.who.id)),
            (!turn.resumed).then(|| format!("## Переписка защиты\n\n{}", describe_thread(side.items, &own[..own.len().saturating_sub(1)]))),
            Some(format!("## Открытые находки и ответ защитника\n\n{}", describe_open(&side.open, turn.severities, last))),
            Some(REBUTTAL_FORM.to_string()),
        ])
    }

    fn defense_check(&self, open: &[String]) -> Result<Value> {
        turn_check_schema(self.panel.engine.engine_root, "defense", open)
    }

    fn rebuttal_check(&self, open: &[String]) -> Result<Value> {
        turn_check_schema(self.panel.engine.engine_root, "rebuttal", open)
    }

    fn defend(&self, round: u32, prompt: String, check: Value, carries_context: bool) -> Result<Turn> {
        let Some(choice) = self.choice else { bail!("защитник не выбран") };
        let panel = self.panel;
        let dir = panel.participant_dir(DEFENDER).join("rounds").join(round.to_string());
        let check = panel.check_file(&dir, "turn-check.schema.json", &check)?;
        // Агент — имплементатора либо свежего защитника; права — шага `review`: защитник не правит файлы.
        let call = panel.call(&choice.participant, participant_session(panel.step(), DEFENDER), prompt, &packaged_schema(panel.engine.engine_root, "review-defense"), vec![Predicate::Schema { path: check }], turn_attempts(), carries_context);
        // Сессия имплементатора берёт агента у имплементатора, а не у выбора `defender`: происхождение свежего защитника к ней не относится.
        panel.run_one(&choice.participant, Seat { origin: choice.record["mode"] == "fresh", ..Seat::of("defender").round(round) }, &call, &dir)
    }

    fn rebut(&self, who: &Participant, round: u32, prompt: String, check: Value, carries_context: bool) -> Result<Turn> {
        let panel = self.panel;
        let dir = panel.participant_dir(&who.id).join("rounds").join(round.to_string());
        let check = panel.check_file(&dir, "turn-check.schema.json", &check)?;
        let call = panel.turn(who, prompt, &packaged_schema(panel.engine.engine_root, "review-rebuttal"), &check, carries_context);
        panel.run_one(who, Seat::of("reviewer").round(round), &call, &dir)
    }
}

/// Каталог шага: последние проход цикла, попытка работы и итерация.
pub(crate) fn find_step_dir(job_dir: &Path, step: &str) -> Option<std::path::PathBuf> {
    let latest = |dir: &Path, prefix: &str| -> Option<std::path::PathBuf> {
        let numbers = fs::read_dir(dir).ok()?.flatten().filter_map(|entry| entry.file_name().to_string_lossy().strip_prefix(prefix)?.parse::<u32>().ok());
        numbers.max().map(|number| dir.join(format!("{prefix}{number}")))
    };
    let mut dir = job_dir.join("steps");
    for prefix in ["pass-", "attempt-", "iter-"] {
        dir = latest(&dir, prefix).unwrap_or(dir);
    }
    fs::read_dir(&dir).ok()?.flatten().map(|entry| entry.path()).find(|path| path.file_name().and_then(|name| name.to_str()).and_then(|name| name.split_once('-')).is_some_and(|(index, id)| id == step && index.chars().all(|sign| sign.is_ascii_digit())))
}

impl Engine<'_> {
    /// Текстовый выход шага имплементатора — свежему защитнику: итоговый текст последней попытки
    /// из её вывода, разобранного бэкендом агента, а без него — структурированный выход.
    fn implementer_text(&self, job: &str, step: &str, record: &Value) -> Option<String> {
        // Перенесённый шаг читается из каталога исходного прогона.
        let source = self.resume.filter(|_| record.get("reused_from").is_some()).map(|plan| plan.source_dir.join("jobs").join(job));
        let dir = find_step_dir(&source.unwrap_or_else(|| self.job_dir(job)), step)?;
        let attempt = record["attempts"].as_array().map_or(0, Vec::len);
        let stdout = dir.join(if attempt <= 1 { "stdout.log".to_string() } else { format!("stdout.{attempt}.log") });
        let declared = self.job(job)?.steps.iter().find(|candidate| candidate.common.id == step)?;
        if let (StepBody::Agent { agent, .. }, Ok(output)) = (&declared.body, fs::read(&stdout)) {
            let (mut said, mut pieces) = (None, Vec::new());
            for line in String::from_utf8_lossy(&output).split('\n') {
                match backend::parse(agent, line, true, "standard") {
                    backend::Event::Result(outcome) => said = outcome.text.or(said),
                    backend::Event::Text(piece) => pieces.push(piece),
                    _ => {}
                }
            }
            let found = said.or_else(|| (!pieces.is_empty()).then(|| pieces.join("\n")));
            if let Some(found) = found.filter(|found| !found.trim().is_empty()) {
                return Some(found);
            }
        }
        fs::read_to_string(dir.join("output.json")).ok()
    }

    /// Выбор защитника режима `defend`. Первое подходящее: сама сессия имплементатора (`resume`),
    /// один её форк на шаг, когда она принадлежит исходному прогону или её может продолжить кто-то ещё,
    /// иначе свежий агент `defender` стратегии с причиной. Второе — его диалог: сессия и форк ли это.
    fn choose_defender(&self, place: &Place, fresh: &Participant, implementer: Option<&ImplementerRef>) -> (DefenderChoice, Option<(String, bool)>) {
        let job = place.run.job;
        let participant = Participant { id: DEFENDER.to_string(), ..fresh.clone() };
        let named = implementer.map(|named| format!("{}.{}", named.job, named.step));
        let fresh_choice = |reason: &str, report: Option<String>| {
            let mut record = json!({ "kind": "defender", "mode": "fresh" });
            if let Some(named) = &named {
                record["implementer"] = json!(named);
            }
            record["agent"] = json!(participant.agent);
            if let Some(model) = &participant.model {
                record["model"] = json!(model);
            }
            record["reason"] = json!(reason);
            (DefenderChoice { record, participant: participant.clone(), implementer_text: report }, None)
        };
        let (Some(implementer), Some(named)) = (implementer, &named) else { return fresh_choice("no_implementer", None) };
        let record = self.state().records.get(&implementer.job).and_then(|record| record["steps"].as_array()).and_then(|steps| steps.iter().find(|candidate| candidate["id"] == implementer.step.as_str())).cloned();
        let report = record.as_ref().and_then(|record| self.implementer_text(&implementer.job, &implementer.step, record));
        // Claude хранит сессии по каталогу: из чужого дерева сессии имплементатора не найти.
        if self.job(&implementer.job).is_some_and(|other| tree_key(other) != tree_key(job)) {
            return fresh_choice("other_tree", report);
        }
        let declared = self.job(&implementer.job).and_then(|other| other.steps.iter().find(|candidate| candidate.common.id == implementer.step));
        let (Some(StepBody::Agent { agent, model, effort, .. }), Some(session)) = (declared.map(|declared| &declared.body), record.as_ref().and_then(|record| record["session"].as_str())) else { return fresh_choice("no_session", report) };
        let Some(caps) = self.config.backends.get(agent).map(|config| backend::capabilities(agent, config)).filter(|caps| caps.sessions) else { return fresh_choice("no_session", report) };
        if caps.schema.is_none() {
            return fresh_choice("no_schema", report);
        }
        // Сессию исходного прогона либо ту, что может продолжить кто-то ещё, движок форкает.
        let reason = if record.as_ref().is_some_and(|record| record.get("reused_from").is_some()) {
            Some("reused")
        } else {
            (!self.continuable_in_place(implementer, job, &place.step.common.id)).then_some("shared")
        };
        if reason.is_some() && !caps.forks {
            return fresh_choice("no_fork", report);
        }
        // Форк сообщает цену вместе с исходной сессией; цену перенесённой знает только её запись.
        if let Some(cost) = record.as_ref().and_then(|record| record["attempts"].as_array()?.last()?["usage"]["session_cost_usd"].as_f64()) {
            self.note_session_cost(session, cost);
        }
        let mut choice = json!({ "kind": "defender", "implementer": named, "agent": agent });
        if let Some(model) = model {
            choice["model"] = json!(model);
        }
        choice["mode"] = json!(if reason.is_some() { "fork" } else { "resume" });
        if let Some(reason) = reason {
            choice["reason"] = json!(reason);
        }
        // Агент, модель и effort — имплементатора.
        let participant = Participant { id: DEFENDER.to_string(), agent: agent.clone(), model: model.clone(), effort: effort.clone(), ..Participant::default() };
        (DefenderChoice { record: choice, participant, implementer_text: None }, Some((session.to_string(), reason.is_some())))
    }

    /// Можно ли продолжить сессию имплементатора на месте: шаги одной работы идут по очереди, а законченную
    /// работу без `session_group` продолжить некому, если на того же имплементатора не ссылается другой шаг review.
    /// Правило статическое: захват «кто первый» дал бы прогону случайную раскладку диалогов.
    fn continuable_in_place(&self, implementer: &ImplementerRef, job: &Job, step: &str) -> bool {
        let named_by_other = || {
            let steps = self.pipeline.jobs.iter().flat_map(|other| other.steps.iter().map(move |candidate| (other, candidate)));
            steps.filter(|(other, candidate)| !(other.id == job.id && candidate.common.id == step)).any(|(_, candidate)| matches!(&candidate.body, StepBody::Review { implementer: Some(named), .. } if named == implementer))
        };
        implementer.job == job.id || self.job(&implementer.job).is_none_or(|other| other.session_group.is_none()) && !named_by_other()
    }

    /// Исполнить шаг `review`. Исход шага — исход агрегатора: его выход, попытки и результаты проверок.
    /// Отказ ревьюера шага не роняет — агрегатор получает отметку и причину. Шаг проваливается без
    /// агрегатора, если находок не дал ни один ревьюер, и останавливается, если ревьюера оборвали
    /// бюджет или отмена.
    pub(crate) fn perform_review(&self, place: &Place) -> Result<Performed> {
        let step: &Step = place.step;
        let StepBody::Review { prompt, output_schema_path, permissions, mode, rounds, reviewers, aggregator, defender, implementer, unresolved, .. } = &step.body else { bail!("шаг не review") };
        let panel = Panel { engine: self, place, family: "review", permissions: permissions.clone() };
        let (Some(aggregator), None) = (aggregator, unresolved) else {
            let reason = unresolved.as_ref().map_or_else(|| "стратегия ревью не разрешена".to_string(), |unresolved| describe_strategy_unresolved(unresolved, "стратегия ревью"));
            return panel.finish(Turn::bare("failed", reason, "expect_failed", None));
        };
        // Сессии участников живут только внутри шага.
        for (id, who) in crate::panel::members(step) {
            panel.forget(&who.agent, &participant_session(step, id));
        }

        let findings_schema = packaged_schema(self.engine_root, "review-findings");
        let outcomes = pool(reviewers, panel.concurrency(), |reviewer| {
            // Ревьюер как вызов агента: находки проверяются встроенной схемой, невалидные дают один повтор с ошибкой схемы.
            let call = panel.turn(reviewer, join_parts(vec![Some(reviewer_task(prompt, reviewer)), Some(FINDINGS_INSTRUCTION.to_string())]), &findings_schema, &findings_schema, true);
            panel.run_one(reviewer, Seat::of("reviewer"), &call, &panel.participant_dir(&reviewer.id))
        })?;
        if let Some(stopped) = outcomes.iter().position(Turn::halted) {
            return panel.finish(outcomes.into_iter().nth(stopped).expect("исход ревьюера"));
        }
        let findings: Vec<Result<&Value, String>> = outcomes.iter().map(|outcome| outcome.answer().ok_or_else(|| outcome.why())).collect();
        if findings.iter().all(Result::is_err) {
            let named: Vec<String> = reviewers.iter().zip(&findings).map(|(reviewer, entry)| format!("{}: {}", reviewer.id, entry.as_ref().err().cloned().unwrap_or_default())).collect();
            return panel.finish(Turn::bare("failed", format!("ни один ревьюер не дал находок — {}", named.join("; ")), "expect_failed", None));
        }

        let prompt = if mode == "defend" {
            let (choice, dialog) = self.choose_defender(place, defender.as_ref().unwrap_or(aggregator), implementer.as_ref());
            // У `resume` псевдоним защитника засевается сессией имплементатора: ходы продолжают её саму,
            // у `fork` — её форк; контекст в ней уже есть.
            let alias = crate::agent::session_alias(place.run, &choice.participant.agent, &participant_session(step, DEFENDER));
            self.forget_session(&alias);
            if let Some((session, fork)) = &dialog {
                self.seed_session(place.run, &alias, session, *fork);
            }
            let review = Review { panel: &panel, prompt, aggregator, reviewers, choice: Some(&choice) };
            match review.defend(&findings, rounds.map_or(DEFAULT_DEFEND_ROUNDS, |rounds| rounds.0 as u32))? {
                Ok(prompt) => prompt,
                Err(stopped) => return panel.finish(stopped),
            }
        } else {
            Review { panel: &panel, prompt, aggregator, reviewers, choice: None }.aggregator_prompt(&findings)
        };

        // Повтор шага — попытки агрегатора с теми же находками либо той же защитой.
        let call = panel.call(aggregator, participant_session(step, AGGREGATOR), prompt, output_schema_path, step.common.expect.clone(), step.common.attempts.clone(), true);
        let outcome = panel.run_one(aggregator, Seat::of("aggregator"), &call, &panel.participant_dir(AGGREGATOR))?;
        panel.finish(outcome)
    }
}

impl Review<'_, '_, '_> {
    /// Режим `defend`: общие раунды защиты находок ревьюеров, затем запрос агрегатора со статусами
    /// находок. Исход участника вместо запроса — защиту оборвали отмена или бюджет, и агрегатора нет.
    fn defend(&self, findings: &[Result<&Value, String>], rounds: u32) -> Result<Result<String, Turn>> {
        let panel = self.panel;
        let Some(choice) = self.choice else { bail!("защитник не выбран") };
        let defender = &choice.record;
        panel.record(DEFENSE_FILE, defender)?;
        let mut event = json!({ "mode": defender["mode"] });
        for key in ["implementer", "agent", "model", "reason"] {
            if let Some(value) = defender.get(key) {
                event[key] = value.clone();
            }
        }
        panel.event("defender", event)?;

        // Ревьюер с пустым списком в защите не участвует.
        let branches: Vec<(Branch, Option<&str>)> = self
            .reviewers
            .iter()
            .zip(findings)
            .filter_map(|(reviewer, entry)| {
                let found = entry.as_ref().ok()?;
                let items = findings_of(&reviewer.id, found);
                (!items.is_empty()).then(|| (Branch { who: reviewer, items }, found["summary"].as_str()))
            })
            .collect();
        for finding in branches.iter().flat_map(|(branch, _)| &branch.items) {
            panel.record(DEFENSE_FILE, finding)?;
        }
        let summaries: Vec<Option<&str>> = branches.iter().map(|(_, summary)| *summary).collect();
        let branches: Vec<Branch> = branches.into_iter().map(|(branch, _)| branch).collect();

        // Без сессии ход доступен, но дороже и беднее: каждый ход — новый процесс с заданием и всей перепиской.
        let (job, step_id) = (&panel.place.run.job.id, &panel.step().common.id);
        let stateless = (!branches.is_empty() && !panel.resumable(&choice.participant.agent)).then(|| ("защитник".to_string(), choice.participant.agent.as_str())).into_iter().chain(branches.iter().filter(|branch| !panel.resumable(&branch.who.agent)).map(|branch| (format!("ревьюер {}", branch.who.id), branch.who.agent.as_str())));
        for (who, agent) in stateless {
            panel.engine.event(json!({ "kind": "backend.degraded", "backend": agent, "capability": "sessions", "detail": format!("{who} шага {job}/{step_id} защищает находки без сессии: каждый ход несёт задание и всю переписку заново") }))?;
        }

        let result = Defense { panel, file: DEFENSE_FILE, defender_id: DEFENDER, rounds, defender_agent: &choice.participant.agent, defender_has_context: defender["mode"] != "fresh", branches: &branches, dialect: self }.run()?;

        let count = |status: &str| result.settled.values().filter(|(settled, _)| *settled == status).count();
        let counts = json!({ "accepted": count("accepted"), "withdrawn": count("withdrawn"), "contested": count("contested") });
        let mut outcome = json!({ "kind": "outcome" });
        outcome.as_object_mut().expect("объект").extend(counts.as_object().cloned().unwrap_or_default());
        panel.record(DEFENSE_FILE, &outcome)?;
        panel.event("defense.finished", counts)?;

        if let Some(stopped) = result.stopped {
            return Ok(Err(stopped));
        }
        // Последний ход мог перейти бюджет, а агрегатор — ещё один ход.
        if let Some(exceeded) = panel.budget_stop() {
            return Ok(Err(exceeded));
        }

        // Запрос агрегатора: задача, строка о защитнике, находки каждого ревьюера со статусом, итоговой
        // серьёзностью и перепиской, ревьюеры без находок с причинами, указания стратегии и роль.
        let blocks: Vec<String> = branches
            .iter()
            .zip(&summaries)
            .map(|(branch, summary)| {
                let head = join_parts(vec![Some(format!("### Ревьюер `{}`", branch.who.id)), branch.who.focus.as_ref().map(|focus| format!("Фокус: {focus}")), summary.filter(|summary| !summary.is_empty()).map(|summary| format!("Итог ревьюера: {summary}"))]);
                let ids: HashSet<&str> = branch.items.iter().map(|finding| text(finding, "id")).collect();
                let relevant = messages_about(&ids, &branch.who.id, &result.messages);
                let described = branch.items.iter().map(|finding| {
                    let id = text(finding, "id");
                    let (status, severity) = result.settled.get(id).map_or(("contested", None), |(status, severity)| (*status, severity.as_deref()));
                    let status = match status {
                        "accepted" => "accepted — защитник принял",
                        "withdrawn" => "withdrawn — ревьюер снял",
                        _ => "contested — спор не разрешён",
                    };
                    let thread = finding_thread(id, &relevant);
                    Some(join_parts(vec![Some(describe_finding(finding, severity)), Some(format!("Статус: {status}")), (!thread.is_empty()).then(|| format!("Переписка:\n{}", thread.join("\n")))]))
                });
                join_parts(std::iter::once(Some(head)).chain(described).collect())
            })
            .collect();
        let without: Vec<String> = self
            .reviewers
            .iter()
            .zip(findings)
            .filter_map(|(reviewer, entry)| {
                let reason = match entry {
                    Err(failure) => format!("ревью сорвалось — {failure}"),
                    Ok(_) if branches.iter().any(|branch| branch.who.id == reviewer.id) => return None,
                    Ok(_) => "находок нет".to_string(),
                };
                Some(format!("- `{}`{}: {reason}", reviewer.id, reviewer.focus.as_ref().map_or_else(String::new, |focus| format!(" (фокус: {focus})"))))
            })
            .collect();
        Ok(Ok(join_parts(vec![
            Some(self.prompt.to_string()),
            Some(format!("## Защита находок\n\n{}", describe_defender(defender))),
            (!blocks.is_empty()).then(|| format!("## Находки ревьюеров\n\n{}", blocks.join("\n\n"))),
            (!without.is_empty()).then(|| format!("## Ревьюеры без находок\n\n{}", without.join("\n"))),
            self.aggregator.prompt.as_ref().map(|guidance| format!("## Указания стратегии\n\n{guidance}")),
            Some(DEFEND_AGGREGATOR_ROLE.to_string()),
        ])))
    }
}
