//! Шаг `discuss`: предложения участников по нескольку разом, черновик автора, возражения
//! участников по точкам черновика, общие раунды защиты черновика автором и итог агрегатора
//! по схеме шага с полями движка. Перенос `run/exec/discussStep.ts` и `steps/discuss/discuss.ts`.

use anyhow::{Result, bail};
use burnex_document::model::{Participant, Predicate, Step, StepBody};
use burnex_document::strategy::describe_strategy_unresolved;
use serde_json::{Value, json};

use crate::Engine;
use crate::panel::{AGGREGATOR, AUTHOR, Branch, Defense, Dialect, Panel, Seat, Side, Turn, TurnView, agent_label, join_parts, packaged_schema, participant_session, pool, read_schema, text};
use crate::step::{Performed, Place};

/// Журнал шага в его каталоге.
const DISCUSS_FILE: &str = "discuss.ndjson";
/// Поля итога, которые движок требует при любой `output_schema` шага.
const ENGINE_FIELDS: [&str; 3] = ["agreed", "unresolved", "changed_by_aggregator"];

const MERMAID_LABEL_RULE: &str = "В Mermaid текст каждого узла и подпись ребра бери в двойные кавычки: `A[\"/burnex/schema/*.json\"]`, `A -->|\"push в main\"| B`. Без кавычек символы `/ \\ ( ) [ ] { } < > | # ;` Mermaid читает как разметку и диаграмму не рисует; кавычку внутри текста пиши `#quot;`.";

fn proposal_form() -> String {
    format!(
        "## Форма ответа\n\nТы — один из участников, независимо предлагающих подход. Чужих предложений ты не видишь.\nОтдай предложение по схеме: `summary` — суть в двух-трёх фразах, `approach` — как устроить реализацию,\n`decisions` — ключевые решения `{{ question, choice, rationale }}`, `risks` — риски,\n`diagrams` — диаграммы Mermaid `{{ title, kind: \"mermaid\", source }}`, если они проясняют подход (пустой список — тоже ответ).\n{MERMAID_LABEL_RULE}\nФайлы не правь: шаг discuss — про обсуждение, реализацию сделают следующие шаги."
    )
}

fn draft_form() -> String {
    format!(
        "## Твоя роль\n\nТы — автор. Своих предложений ты не подавал; сведи предложения участников в ОДИН черновик и будь готов его защищать.\n- Точки решения — вопросы, по которым нужно выбрать: `d1, d2, …` строго по порядку. В каждой —\n  `options` — варианты участников (`by` — id участника; свой вариант — `author`), `choice` — выбранный, `rationale` — почему\n  он, а не остальные. Отклонённые варианты не теряй: по ним участники будут возражать.\n- Несовместимые архитектуры не смешивай: корневая точка выбирает одну, другая уходит в отклонённые варианты.\n- `diagrams` — диаграммы Mermaid `g1, g2, …` по порядку, `decisions` — id решений, которые диаграмма показывает.\n  {MERMAID_LABEL_RULE}\n- `risks` — риски с мерами.\nОтветь черновиком по схеме. Файлы не правь."
    )
}

const OBJECTIONS_FORM: &str = "## Форма ответа\n\nВозражай против черновика по точкам, а не против черновика целиком, и не защищай своё предложение как таковое:\n`objections` — список `{ target, weight, title, breaks, alternative }`, где `target` — id решения (`d<n>`) или диаграммы (`g<n>`),\n`weight` — `blocking`, если с этим решением реализация сломается или будет заметно хуже, иначе `preference`.\nУ `blocking` обязательны `breaks` — что именно сломается — и `alternative` — что выбрать вместо; у `preference` они могут быть null.\nПожелания (`preference`) уйдут агрегатору заметками, спорить по ним не будут. Пустой список — тоже ответ. Файлы не правь.";

const DEFENSE_FORM: &str = "## Форма ответа\n\nОтветь одним ходом по схеме защиты: `text` — общий довод, `responses` — ровно по одному ответу на каждое открытое возражение:\n`finding` — его id, `stance` — `accept` (возражение верно), `dispute` (неверно) или `clarify` (верно не так, как сказано),\n`text` — довод, `evidence` — опора в коде или задаче либо null, `change` — у `accept` обязательно: `{ choice, rationale }` —\nновая формулировка решения, на которое возражали; иначе null.\nПринимай только то, что действительно лучше: согласие «чтобы не спорить» портит документ, а спорное решит агрегатор по доводам сторон.\nЧерновик не переписывай: принятая правка живёт в `change`. Файлы не правь.";

const REBUTTAL_FORM: &str = "## Форма ответа\n\nОтветь одним ходом: `text` — общий довод, `responses` — ровно по одному ответу на каждое своё открытое возражение:\n`finding` — его id, `stance` — `maintain` (настаиваешь) или `withdraw` (снимаешь), `text` — довод.\nСнимай возражение, только если довод автора его действительно снимает. Файлы не правь.";

fn aggregator_role() -> String {
    format!(
        "## Твоя роль\n\nТы — агрегатор. Собери итоговый документ строго по схеме выхода шага:\n- за основу — черновик; `accepted` — примени правку автора к своему решению;\n- `withdrawn` — решение остаётся как в черновике;\n- `contested` — реши сам, взвесив доводы сторон;\n- пожелания учитывай, только если они не спорят с решениями.\nНе сшивай несовместимое: если решение по спорной точке затрагивает другие решения и пересобрать их согласованно нельзя,\nпоставь `agreed: false` и перечисли несогласованное в `unresolved` (`decision` — id решения черновика, `reason`).\nРешения, которые ты изменил, хотя их никто не оспаривал и автор не принимал правку, перечисли в `changed_by_aggregator`.\n`agreed: true` — только если несогласованного нет. Диаграммы — Mermaid, со ссылками на id решений. Файлы не правь.\n{MERMAID_LABEL_RULE}"
    )
}

fn list<'v>(value: &'v Value, key: &str) -> impl Iterator<Item = &'v Value> {
    value[key].as_array().into_iter().flatten()
}

fn ids_of(value: &Value, key: &str) -> Vec<String> {
    list(value, key).map(|entry| text(entry, "id").to_string()).collect()
}

/// Схема проверки черновика: `options[].by` — участник, давший предложение, либо `author`.
/// Остальное, что схемой не выразить, проверяет `draft_problems` после хода.
fn draft_check_schema(engine_root: &str, proposers: &[&str]) -> Result<Value> {
    let mut base = read_schema(&packaged_schema(engine_root, "discuss-draft"))?;
    let names: Vec<&str> = proposers.iter().copied().chain([AUTHOR]).collect();
    base["properties"]["decisions"]["items"]["properties"]["options"]["items"]["properties"]["by"] = json!({ "type": "string", "enum": names });
    Ok(base)
}

/// Проверки черновика сверх схемы: решения — `d1, d2, …` по порядку, диаграммы — `g1, g2, …`,
/// ссылки диаграмм — на решения черновика. Пустой список — черновик годен.
fn draft_problems(draft: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, decision) in list(draft, "decisions").enumerate() {
        let number = index + 1;
        if text(decision, "id") != format!("d{number}") {
            problems.push(format!("решение {number} обязано иметь id d{number}, а не {}", text(decision, "id")));
        }
    }
    let ids = ids_of(draft, "decisions");
    for (index, diagram) in list(draft, "diagrams").enumerate() {
        let number = index + 1;
        if text(diagram, "id") != format!("g{number}") {
            problems.push(format!("диаграмма {number} обязана иметь id g{number}, а не {}", text(diagram, "id")));
        }
        for named in list(diagram, "decisions").filter_map(Value::as_str).filter(|named| !ids.iter().any(|id| id == named)) {
            problems.push(format!("диаграмма {} ссылается на решение {named}, которого в черновике нет", text(diagram, "id")));
        }
    }
    if ids.is_empty() {
        problems.push("в черновике нет ни одной точки решения".to_string());
    }
    problems
}

/// Схема проверки возражений: `target` — id решения или диаграммы черновика; у `blocking`
/// поля `breaks` и `alternative` не `null`.
fn objections_check_schema(engine_root: &str, draft: &Value) -> Result<Value> {
    let mut base = read_schema(&packaged_schema(engine_root, "discuss-objections"))?;
    let targets: Vec<String> = ids_of(draft, "decisions").into_iter().chain(ids_of(draft, "diagrams")).collect();
    let item = &mut base["properties"]["objections"]["items"];
    item["properties"]["target"] = json!({ "type": "string", "enum": targets });
    item["if"] = json!({ "properties": { "weight": { "const": "blocking" } }, "required": ["weight"] });
    item["then"] = json!({ "properties": { "breaks": { "type": "string", "minLength": 1 }, "alternative": { "type": "string", "minLength": 1 } } });
    Ok(base)
}

/// Возражения участника из его выхода: id `<участник>.<n>` в порядке ответа.
fn objections_of(participant: &str, structured: &Value) -> Vec<Value> {
    list(structured, "objections")
        .enumerate()
        .map(|(index, entry)| {
            let weight = if entry["weight"] == "blocking" { "blocking" } else { "preference" };
            json!({ "kind": "objection", "id": format!("{participant}.{}", index + 1), "by": participant, "target": text(entry, "target"), "weight": weight, "title": text(entry, "title"), "breaks": entry["breaks"].as_str(), "alternative": entry["alternative"].as_str() })
        })
        .collect()
}

/// Схема проверки хода защиты: ответы покрывают ровно открытые возражения, у `accept` правка
/// `change` обязательна; ход участника — `maintain | withdraw` по каждому своему открытому возражению.
fn turn_check_schema(engine_root: &str, kind: &str, open: &[String]) -> Result<Value> {
    let mut base = read_schema(&packaged_schema(engine_root, if kind == "defense" { "discuss-defense" } else { "discuss-rebuttal" }))?;
    let responses = &mut base["properties"]["responses"];
    responses["minItems"] = json!(open.len());
    responses["maxItems"] = json!(open.len());
    responses["items"]["properties"]["finding"] = json!({ "type": "string", "enum": open });
    if kind == "defense" {
        responses["items"]["if"] = json!({ "properties": { "stance": { "const": "accept" } }, "required": ["stance"] });
        responses["items"]["then"] = json!({ "properties": { "change": { "type": "object", "properties": { "choice": { "type": "string", "minLength": 1 }, "rationale": { "type": "string" } }, "required": ["choice", "rationale"], "additionalProperties": false } } });
    }
    responses["allOf"] = open.iter().map(|id| json!({ "contains": { "properties": { "finding": { "const": id } }, "required": ["finding"] } })).collect();
    Ok(base)
}

/// Схема итога: схема шага с полями движка в `properties` и `required` корня, а не через
/// `allOf`, — так схема с `additionalProperties: false` остаётся рабочей.
fn with_engine_fields(mut schema: Value) -> Value {
    let required: Vec<Value> = list(&schema, "required").filter(|name| !ENGINE_FIELDS.iter().any(|field| *name == field)).cloned().chain(ENGINE_FIELDS.iter().map(|field| json!(field))).collect();
    schema["type"] = json!("object");
    if !schema["properties"].is_object() {
        schema["properties"] = json!({});
    }
    let properties = &mut schema["properties"];
    properties["agreed"] = json!({ "type": "boolean", "description": "Все точки решения согласованы: спорные решены без сшивки, несогласованного нет" });
    properties["unresolved"] = json!({ "type": "array", "description": "Несогласованные решения — по точке на запись", "items": { "type": "object", "properties": { "decision": { "type": "string" }, "reason": { "type": "string" } }, "required": ["decision", "reason"], "additionalProperties": false } });
    properties["changed_by_aggregator"] = json!({ "type": "array", "description": "Id решений, изменённых агрегатором, хотя их никто не оспаривал и автор не принимал", "items": { "type": "string" } });
    schema["required"] = Value::Array(required);
    schema
}

/// Схема проверки итога: инварианты движка поверх схемы итога — при `agreed: true` список
/// `unresolved` пуст, id в `unresolved[].decision` и `changed_by_aggregator` — решения черновика.
fn aggregate_check_schema(merged: &Value, decisions: &[String]) -> Value {
    let ids = json!({ "type": "string", "enum": decisions });
    let mut check = merged.clone();
    check["properties"]["unresolved"]["items"]["properties"] = json!({ "decision": ids, "reason": { "type": "string" } });
    check["properties"]["changed_by_aggregator"] = json!({ "type": "array", "items": ids });
    check["if"] = json!({ "properties": { "agreed": { "const": true } }, "required": ["agreed"] });
    check["then"] = json!({ "properties": { "unresolved": { "maxItems": 0 } } });
    check
}

fn signature(participant: &Participant) -> String {
    let focus = participant.focus.as_ref().map_or_else(String::new, |focus| format!(", фокус: {focus}"));
    format!("— Участник `{}` ({}){focus}", participant.id, agent_label(&participant.agent, participant.model.as_deref()))
}

/// Задание участника: задача шага, затем его `focus`.
fn participant_task(prompt: &str, participant: &Participant) -> String {
    join_parts(vec![Some(prompt.to_string()), participant.focus.as_ref().map(|focus| format!("## Твой фокус\n\n{focus}"))])
}

fn describe_proposal(participant: &Participant, proposal: &Value) -> String {
    let decisions: Vec<String> = list(proposal, "decisions").map(|decision| format!("- {}: **{}** — {}", text(decision, "question"), text(decision, "choice"), text(decision, "rationale"))).collect();
    let risks: Vec<String> = list(proposal, "risks").map(|risk| format!("- {}", risk.as_str().unwrap_or_default())).collect();
    let diagrams = list(proposal, "diagrams").map(|diagram| Some(format!("{}\n\n```mermaid\n{}\n```", text(diagram, "title"), text(diagram, "source"))));
    join_parts(
        [
            Some(signature(participant)),
            Some(text(proposal, "summary").to_string()),
            Some(format!("Подход: {}", text(proposal, "approach"))),
            (!decisions.is_empty()).then(|| format!("Решения:\n{}", decisions.join("\n"))),
            (!risks.is_empty()).then(|| format!("Риски:\n{}", risks.join("\n"))),
        ]
        .into_iter()
        .chain(diagrams)
        .collect(),
    )
}

/// Черновик текстом — участникам и агрегатору.
fn describe_draft(draft: &Value) -> String {
    let decisions: Vec<String> = list(draft, "decisions")
        .map(|decision| {
            let options: Vec<String> = list(decision, "options").map(|option| format!("- {}: {}", text(option, "by"), text(option, "summary"))).collect();
            join_parts(vec![Some(format!("### {} — {}", text(decision, "id"), text(decision, "question"))), Some(format!("Выбор: **{}** — {}", text(decision, "choice"), text(decision, "rationale"))), (!options.is_empty()).then(|| format!("Варианты:\n{}", options.join("\n")))])
        })
        .collect();
    let diagrams: Vec<String> = list(draft, "diagrams")
        .map(|diagram| {
            let shown = list(diagram, "decisions").filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
            format!("### {} — {} (решения: {})\n\n```mermaid\n{}\n```", text(diagram, "id"), text(diagram, "title"), if shown.is_empty() { "—" } else { &shown }, text(diagram, "source"))
        })
        .collect();
    let risks: Vec<String> = list(draft, "risks").map(|risk| format!("- {} — {}", text(risk, "risk"), text(risk, "mitigation"))).collect();
    join_parts(vec![Some(text(draft, "summary").to_string()), Some(format!("## Решения\n\n{}", decisions.join("\n\n"))), (!diagrams.is_empty()).then(|| format!("## Диаграммы\n\n{}", diagrams.join("\n\n"))), (!risks.is_empty()).then(|| format!("## Риски\n\n{}", risks.join("\n")))])
}

fn describe_objection(objection: &Value) -> String {
    join_parts(vec![
        Some(format!("### {} — {}: {}", text(objection, "id"), text(objection, "target"), text(objection, "title"))),
        objection["breaks"].as_str().map(|breaks| format!("Что сломается: {breaks}")),
        objection["alternative"].as_str().map(|alternative| format!("Альтернатива: {alternative}")),
    ])
}

/// Ответ хода по одному возражению — строка переписки.
fn describe_answer(message: &Value, finding: &str) -> Option<String> {
    let response = list(message, "responses").find(|entry| entry["finding"] == finding)?;
    let from = text(message, "from");
    let who = if from == AUTHOR { "автор".to_string() } else { format!("участник `{from}`") };
    let change = response.get("change").filter(|change| !change.is_null()).map_or_else(String::new, |change| format!("\n  Правка: **{}** — {}", text(change, "choice"), text(change, "rationale")));
    let evidence = response["evidence"].as_str().map_or_else(String::new, |evidence| format!("\n  Довод из кода или задачи: {evidence}"));
    Some(format!("- раунд {}, {who}: **{}** — {}{evidence}{change}", message["round"], text(response, "stance"), text(response, "text")))
}

/// Сорванный ход — строка переписки вместо ответов.
fn describe_missing(message: &Value) -> Option<String> {
    let from = text(message, "from");
    let who = if from == AUTHOR { "автора".to_string() } else { format!("участника `{from}`") };
    if message["invalid"] == true {
        return Some(format!("- раунд {}: ход {who} дважды не прошёл схему — ответа нет", message["round"]));
    }
    message["failure"].as_str().map(|failure| format!("- раунд {}: ход {who} сорвался — {failure}", message["round"]))
}

/// Переписка по одному возражению, в порядке ходов.
fn objection_thread(id: &str, messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match describe_missing(message) {
            Some(missing) => (message["from"] == AUTHOR || id.starts_with(&format!("{}.", text(message, "from")))).then_some(missing),
            None => describe_answer(message, id),
        })
        .collect()
}

fn last_from<'m>(messages: &'m [Value], from: &str) -> Option<&'m Value> {
    messages.iter().rfind(|message| message["from"] == from)
}

/// Шаг `discuss` в исполнении: его задача, автор и годный черновик.
struct Discuss<'d, 'p, 'e> {
    panel: &'d Panel<'p, 'e>,
    prompt: &'d str,
    author: &'d Participant,
    draft: &'d Value,
}

impl Discuss<'_, '_, '_> {
    fn schema(&self, name: &str) -> String {
        packaged_schema(self.panel.engine.engine_root, name)
    }

    /// Ход раунда защиты: автора — по схеме защиты, участника — по схеме возражения.
    fn round_turn(&self, who: &Participant, round: u32, prompt: String, check: &Value, carries_context: bool) -> Result<Turn> {
        let panel = self.panel;
        let (role, schema) = if who.id == AUTHOR { ("author", "discuss-defense") } else { ("participant", "discuss-rebuttal") };
        let dir = panel.participant_dir(&who.id).join("rounds").join(round.to_string());
        let check = panel.check_file(&dir, "turn-check.schema.json", check)?;
        let call = panel.turn(who, prompt, &self.schema(schema), &check, carries_context);
        panel.run_one(who, Seat::of(role).phase("defense").round(round), &call, &dir)
    }
}

impl Dialect for Discuss<'_, '_, '_> {
    /// Ход автора в раунде защиты: первый раунд несёт возражения под подписью участника,
    /// следующие — только ответы участников; без сессии — черновик и всю переписку заново.
    fn defender_prompt(&self, turn: &TurnView, sides: &[Side]) -> String {
        let (round, resumed) = (turn.round, turn.resumed);
        let open: Vec<&str> = sides.iter().flat_map(|side| side.open.iter().map(|objection| text(objection, "id"))).collect();
        let blocks: Vec<String> = sides
            .iter()
            .map(|side| {
                let answer = |objection: &Value| last_from(turn.messages, &side.who.id).and_then(|last| describe_answer(last, text(objection, "id")));
                let lines = side.open.iter().map(|objection| {
                    if round == 1 || !resumed {
                        return Some(join_parts(vec![Some(describe_objection(objection)), answer(objection)]));
                    }
                    Some(format!("#### {}\n{}", text(objection, "id"), answer(objection).unwrap_or_default()))
                });
                join_parts(std::iter::once(Some(signature(side.who))).chain(lines).collect())
            })
            .collect();
        let transcript = (round > 1 && !resumed).then(|| {
            let said = turn.messages.iter().map(|message| {
                describe_missing(message).unwrap_or_else(|| {
                    let from = text(message, "from");
                    let who = if from == AUTHOR { "автор".to_string() } else { format!("участник `{from}`") };
                    format!("#### {} — {who}, раунд {}\n\n{}", text(message, "messageId"), message["round"], list(message, "parts").map(|part| text(part, "text")).collect::<Vec<_>>().join("\n"))
                })
            });
            said.collect::<Vec<_>>().join("\n\n")
        });
        let intro = if round == 1 { "Участники возразили против черновика. Ответь на каждое блокирующее возражение." } else { "Участники ответили на твои доводы. Ответь на каждое открытое возражение." };
        join_parts(vec![
            (!resumed && round > 1).then(|| format!("## Черновик\n\n{}", describe_draft(self.draft))),
            Some(format!("## Защита черновика — раунд {round}\n\n{intro}\n\nОткрытые возражения: {}", open.join(", "))),
            transcript.map(|transcript| format!("## Переписка защиты\n\n{transcript}")),
            Some(format!("## {}\n\n{}", if round == 1 { "Возражения участников" } else { "Ответы участников" }, blocks.join("\n\n"))),
            Some(DEFENSE_FORM.to_string()),
        ])
    }

    /// Ход участника в раунде защиты: ответы автора по его открытым возражениям.
    fn rebuttal_prompt(&self, turn: &TurnView, side: &Side) -> String {
        let author = last_from(turn.messages, AUTHOR);
        let blocks: Vec<String> = side.open.iter().map(|objection| join_parts(vec![Some(describe_objection(objection)), author.and_then(|author| describe_answer(author, text(objection, "id")).or_else(|| describe_missing(author)))])).collect();
        let open: Vec<&str> = side.open.iter().map(|objection| text(objection, "id")).collect();
        join_parts(vec![
            (!turn.resumed).then(|| participant_task(self.prompt, side.who)),
            (!turn.resumed).then(|| format!("## Черновик автора\n\n{}", describe_draft(self.draft))),
            Some(format!("## Защита черновика — раунд {}\n\nТы — участник `{}`. Автор ответил на твои возражения: ответь на каждое открытое.\n\nОткрытые возражения: {}", turn.round, side.who.id, open.join(", "))),
            Some(format!("## Твои возражения и ответ автора\n\n{}", blocks.join("\n\n"))),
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
        self.round_turn(self.author, round, prompt, &check, carries_context)
    }

    fn rebut(&self, who: &Participant, round: u32, prompt: String, check: Value, carries_context: bool) -> Result<Turn> {
        self.round_turn(who, round, prompt, &check, carries_context)
    }
}

impl Engine<'_> {
    /// Исполнить шаг `discuss`. Исход шага — исход агрегатора. Шаг проваливается без агрегатора,
    /// если не дошло ни одного предложения или черновика, и останавливается, если ход оборвали
    /// бюджет или отмена.
    pub(crate) fn perform_discuss(&self, place: &Place) -> Result<Performed> {
        let step: &Step = place.step;
        let StepBody::Discuss { prompt, output_schema_path, permissions, rounds, participants, author, aggregator, unresolved, .. } = &step.body else { bail!("шаг не discuss") };
        let panel = Panel { engine: self, place, family: "discuss", permissions: permissions.clone() };
        let (Some(author), Some(aggregator), None) = (author, aggregator, unresolved) else {
            let reason = unresolved.as_ref().map_or_else(|| "стратегия обсуждения не разрешена".to_string(), |unresolved| describe_strategy_unresolved(unresolved, "стратегия обсуждения"));
            return panel.finish(Turn::bare("failed", reason, "expect_failed", None));
        };
        // Сессии участников живут только внутри шага.
        for (id, who) in crate::panel::members(step) {
            panel.forget(&who.agent, &participant_session(step, id));
        }
        let phase = |name: &str, boundary: &str| panel.event("phase", json!({ "phase": name, "boundary": boundary }));
        let schema = |name: &str| packaged_schema(self.engine_root, name);
        let (job, step_id) = (&place.run.job.id, &step.common.id);

        for who in participants.iter().chain([author]).filter(|who| !panel.resumable(&who.agent)) {
            let named = if who.id == AUTHOR { "автор".to_string() } else { format!("участник {}", who.id) };
            self.event(json!({ "kind": "backend.degraded", "backend": who.agent, "capability": "sessions", "detail": format!("{named} шага {job}/{step_id} обсуждает без сессии: каждый ход несёт задание и переписку заново") }))?;
        }

        // 1. Предложения — независимо и по нескольку разом.
        phase("proposals", "started")?;
        let proposal_schema = schema("discuss-proposal");
        let outcomes = pool(participants, panel.concurrency(), |who| {
            let call = panel.turn(who, join_parts(vec![Some(participant_task(prompt, who)), Some(proposal_form())]), &proposal_schema, &proposal_schema, true);
            panel.run_one(who, Seat::of("participant").phase("proposals"), &call, &panel.participant_dir(&who.id))
        })?;
        if let Some(stopped) = outcomes.iter().position(Turn::halted) {
            return panel.finish(outcomes.into_iter().nth(stopped).expect("исход участника"));
        }
        let mut proposals: Vec<(&Participant, &Value)> = Vec::new();
        let mut failed: Vec<(&str, String)> = Vec::new();
        for (who, outcome) in participants.iter().zip(&outcomes) {
            let mut record = json!({ "kind": "proposal", "participant": who.id, "status": outcome.done.status });
            match outcome.answer() {
                Some(proposal) => proposals.push((who, proposal)),
                None => {
                    record["reason"] = json!(outcome.why());
                    failed.push((&who.id, outcome.why()));
                }
            }
            panel.record(DISCUSS_FILE, &record)?;
        }
        phase("proposals", "finished")?;
        if proposals.is_empty() {
            let named: Vec<String> = failed.iter().map(|(id, reason)| format!("{id}: {reason}")).collect();
            return panel.finish(Turn::bare("failed", format!("ни один участник не дал предложения — {}", named.join("; ")), "expect_failed", None));
        }

        // 2. Черновик автора с проверками движка и одним повтором.
        if let Some(exceeded) = panel.budget_stop() {
            return panel.finish(exceeded);
        }
        phase("draft", "started")?;
        let proposers: Vec<&str> = proposals.iter().map(|(who, _)| who.id.as_str()).collect();
        let draft_schema = schema("discuss-draft");
        let draft_turn = |dir: &std::path::Path, prompt: String, carries_context: bool| -> Result<Turn> {
            let check = panel.check_file(dir, "turn-check.schema.json", &draft_check_schema(self.engine_root, &proposers)?)?;
            panel.run_one(author, Seat::of("author").phase("draft"), &panel.turn(author, prompt, &draft_schema, &check, carries_context), dir)
        };
        let draft_dir = panel.participant_dir(AUTHOR).join("draft");
        let without_proposal: Vec<String> = failed.iter().map(|(id, reason)| format!("- `{id}`: {reason}")).collect();
        let first_prompt = join_parts(vec![
            Some(prompt.clone()),
            Some(format!("## Предложения участников\n\n{}", proposals.iter().map(|(who, proposal)| describe_proposal(who, proposal)).collect::<Vec<_>>().join("\n\n"))),
            (!without_proposal.is_empty()).then(|| format!("## Участники без предложения\n\n{}", without_proposal.join("\n"))),
            author.prompt.as_ref().map(|guidance| format!("## Указания стратегии\n\n{guidance}")),
            Some(draft_form()),
        ]);
        let mut draft_outcome = draft_turn(&draft_dir, first_prompt.clone(), true)?;
        if draft_outcome.halted() {
            return panel.finish(draft_outcome);
        }
        let mut problems = draft_outcome.answer().map(draft_problems).unwrap_or_default();
        if !problems.is_empty() {
            let resumed = panel.resumable(&author.agent);
            let lines: Vec<String> = problems.iter().map(|problem| format!("- {problem}")).collect();
            let retry = format!("{}## Прошлый черновик не прошёл проверку\n\n{}\n\nОтветь исправленным черновиком целиком.", if resumed { String::new() } else { format!("{first_prompt}\n\n") }, lines.join("\n"));
            draft_outcome = draft_turn(&draft_dir.join("retry"), retry, !resumed)?;
            if draft_outcome.halted() {
                return panel.finish(draft_outcome);
            }
            problems = draft_outcome.answer().map(draft_problems).unwrap_or_default();
        }
        let Some(draft) = draft_outcome.answer().filter(|_| problems.is_empty()) else {
            let reason = if draft_outcome.answer().is_none() { draft_outcome.why() } else { problems.join("; ") };
            return panel.finish(Turn::bare("failed", format!("автор не дал годного черновика — {reason}"), "expect_failed", None));
        };
        let mut record = json!({ "kind": "draft" });
        record.as_object_mut().expect("объект").extend(draft.as_object().cloned().unwrap_or_default());
        panel.record(DISCUSS_FILE, &record)?;
        phase("draft", "finished")?;

        // 3. Возражения по точкам черновика.
        if let Some(exceeded) = panel.budget_stop() {
            return panel.finish(exceeded);
        }
        phase("objections", "started")?;
        let objections_schema = schema("discuss-objections");
        let objection_outcomes = pool(&proposals, panel.concurrency(), |(who, proposal)| {
            let dir = panel.participant_dir(&who.id).join("objections");
            let resumed = panel.resumable(&who.agent);
            // Сессия участника возобновляется: его задание и предложение в ней уже есть.
            let asked = join_parts(vec![
                (!resumed).then(|| participant_task(prompt, who)),
                (!resumed).then(|| format!("## Твоё предложение\n\n{}", describe_proposal(who, proposal))),
                Some(format!("## Черновик автора\n\nАвтор свёл предложения участников в один черновик.\n\n{}", describe_draft(draft))),
                Some(OBJECTIONS_FORM.to_string()),
            ]);
            let check = panel.check_file(&dir, "turn-check.schema.json", &objections_check_schema(self.engine_root, draft)?)?;
            panel.run_one(who, Seat::of("participant").phase("objections"), &panel.turn(who, asked, &objections_schema, &check, !resumed), &dir)
        })?;
        if let Some(stopped) = objection_outcomes.iter().position(Turn::halted) {
            return panel.finish(objection_outcomes.into_iter().nth(stopped).expect("исход участника"));
        }
        let mut objections: Vec<Value> = Vec::new();
        let mut without: Vec<(&str, String)> = failed.iter().map(|(id, reason)| (*id, format!("предложения нет — {reason}"))).collect();
        for ((who, _), outcome) in proposals.iter().zip(&objection_outcomes) {
            let Some(answer) = outcome.answer() else {
                without.push((&who.id, format!("возражений нет — {}", outcome.why())));
                continue;
            };
            for objection in objections_of(&who.id, answer) {
                panel.record(DISCUSS_FILE, &objection)?;
                objections.push(objection);
            }
        }
        phase("objections", "finished")?;

        // 4. Общие раунды защиты блокирующих возражений.
        let (blocking, preferences): (Vec<&Value>, Vec<&Value>) = objections.iter().partition(|objection| objection["weight"] == "blocking");
        let branches: Vec<Branch> = proposals
            .iter()
            .filter_map(|(who, _)| {
                let own: Vec<Value> = blocking.iter().filter(|objection| objection["by"] == who.id.as_str()).map(|objection| (*objection).clone()).collect();
                (!own.is_empty()).then_some(Branch { who, items: own })
            })
            .collect();
        let mut messages: Vec<Value> = Vec::new();
        let mut statuses: indexmap::IndexMap<String, &'static str> = indexmap::IndexMap::new();
        if !branches.is_empty() {
            phase("defense", "started")?;
            let discuss = Discuss { panel: &panel, prompt, author, draft };
            // Сессия автора уже видела задание и контекст шага в ходе черновика.
            let result = Defense { panel: &panel, file: DISCUSS_FILE, defender_id: AUTHOR, rounds: rounds.0 as u32, defender_agent: &author.agent, defender_has_context: panel.resumable(&author.agent), branches: &branches, dialect: &discuss }.run()?;
            messages = result.messages;
            statuses = result.settled.into_iter().map(|(id, (status, _))| (id, status)).collect();
            phase("defense", "finished")?;
            if let Some(stopped) = result.stopped {
                return panel.finish(stopped);
            }
        }
        let count = |status: &str| statuses.values().filter(|settled| **settled == status).count();
        let counts = json!({ "accepted": count("accepted"), "withdrawn": count("withdrawn"), "contested": count("contested"), "preference": preferences.len() });
        let mut outcome = json!({ "kind": "outcome" });
        outcome.as_object_mut().expect("объект").extend(counts.as_object().cloned().unwrap_or_default());
        panel.record(DISCUSS_FILE, &outcome)?;

        // 5. Итог агрегатора по схеме шага с полями движка.
        if let Some(exceeded) = panel.budget_stop() {
            return panel.finish(exceeded);
        }
        phase("aggregate", "started")?;
        let aggregator_dir = panel.participant_dir(AGGREGATOR);
        let merged = with_engine_fields(read_schema(output_schema_path)?);
        let merged_path = panel.check_file(&aggregator_dir, "output.schema.json", &merged)?;
        let check_path = panel.check_file(&aggregator_dir, "turn-check.schema.json", &aggregate_check_schema(&merged, &ids_of(draft, "decisions")))?;
        let described: Vec<String> = blocking
            .iter()
            .map(|objection| {
                let id = text(objection, "id");
                let status = match statuses.get(id).copied().unwrap_or("contested") {
                    "accepted" => "accepted — автор принял, правка ниже",
                    "withdrawn" => "withdrawn — участник снял",
                    _ => "contested — спор не разрешён, решай ты",
                };
                let thread = objection_thread(id, &messages);
                join_parts(vec![Some(describe_objection(objection)), Some(format!("Статус: {status}")), (!thread.is_empty()).then(|| format!("Переписка:\n{}", thread.join("\n")))])
            })
            .collect();
        let wishes: Vec<String> = preferences.iter().map(|objection| format!("- {} ({}): {}{}", text(objection, "id"), text(objection, "target"), text(objection, "title"), objection["alternative"].as_str().map_or_else(String::new, |alternative| format!(" — {alternative}")))).collect();
        let silent: Vec<String> = without.iter().map(|(id, reason)| format!("- `{id}`: {reason}")).collect();
        let asked = join_parts(vec![
            Some(prompt.clone()),
            Some(format!("## Черновик автора\n\n{}", describe_draft(draft))),
            Some(if described.is_empty() { "## Блокирующие возражения\n\nНет: участники не возразили по существу.".to_string() } else { format!("## Блокирующие возражения\n\n{}", described.join("\n\n")) }),
            (!wishes.is_empty()).then(|| format!("## Пожелания участников\n\n{}", wishes.join("\n"))),
            (!silent.is_empty()).then(|| format!("## Участники без предложения или возражений\n\n{}", silent.join("\n"))),
            aggregator.prompt.as_ref().map(|guidance| format!("## Указания стратегии\n\n{guidance}")),
            Some(aggregator_role()),
        ]);
        // Агрегатор: схема итога с полями движка, `expect` и попытки — шага.
        let expect: Vec<Predicate> = std::iter::once(Predicate::Schema { path: check_path }).chain(step.common.expect.iter().cloned()).collect();
        let call = panel.call(aggregator, participant_session(step, AGGREGATOR), asked, &merged_path, expect, step.common.attempts.clone(), true);
        let outcome = panel.run_one(aggregator, Seat::of("aggregator").phase("aggregate"), &call, &aggregator_dir)?;
        phase("aggregate", "finished")?;
        let mut finished = counts;
        if let Some(agreed) = outcome.done.structured.as_ref().and_then(|structured| structured["agreed"].as_bool()) {
            finished["agreed"] = json!(agreed);
        }
        panel.event("finished", finished)?;
        panel.finish(outcome)
    }
}
