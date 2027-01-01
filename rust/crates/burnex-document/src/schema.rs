//! Проверка документа схемой. Схемы пайплайна, работы и файла конфигурации
//! выгружены из определений zod (`npm run vectors:rust`) и вшиты в программу:
//! правило формы остаётся одно, в TypeScript, а Rust его исполняет.
//!
//! Сверх JSON Schema выгрузка несёт то, что zod делает кодом: `x-trim` — строка
//! обрезается до проверки, `x-rules` — именованные проверки строки,
//! `x-messages` — свой текст отказа шаблона. Отказ называется теми же словами,
//! что в нынешнем движке, для частых случаев (незнакомый ключ, не тот вид,
//! значение вне перечня, шаблон, пустой список, именованные проверки); для
//! остальных — общей фразой с тем же местом.

use std::sync::LazyLock;

use burnex_base::units::js_trim;
use serde_json::Value;

/// Какой документ проверяется.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pipeline,
    Job,
    Config,
    StepManifest,
    PackageManifest,
    ReviewStrategy,
    DiscussionStrategy,
    RunManifest,
    RunStatus,
}

static STEP_MANIFEST: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/step-manifest.schema.json")));
static PACKAGE_MANIFEST: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/package-manifest.schema.json")));
static REVIEW_STRATEGY: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/review-strategy.schema.json")));
static DISCUSSION_STRATEGY: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/discussion-strategy.schema.json")));
static RUN_MANIFEST: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/run-manifest.schema.json")));
static RUN_STATUS: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/run-status.schema.json")));
static PIPELINE: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/pipeline.schema.json")));
static JOB: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/job.schema.json")));
static CONFIG: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/config.schema.json")));

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Bool(false))
}

/// Схема документа.
pub fn schema_of(kind: Kind) -> &'static Value {
    match kind {
        Kind::Pipeline => &PIPELINE,
        Kind::Job => &JOB,
        Kind::Config => &CONFIG,
        Kind::StepManifest => &STEP_MANIFEST,
        Kind::PackageManifest => &PACKAGE_MANIFEST,
        Kind::ReviewStrategy => &REVIEW_STRATEGY,
        Kind::DiscussionStrategy => &DISCUSSION_STRATEGY,
        Kind::RunManifest => &RUN_MANIFEST,
        Kind::RunStatus => &RUN_STATUS,
    }
}

/// Соответствует ли документ своей схеме.
pub fn conforms(kind: Kind, document: &Value) -> bool {
    is_valid(schema_of(kind), document)
}

/// Пробельный символ в понимании регулярных выражений JavaScript.
fn js_space(symbol: char) -> bool {
    symbol == '\u{feff}' || (symbol.is_whitespace() && symbol != '\u{85}')
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Версия в виде MAJOR.MINOR.PATCH с необязательными меткой и сборкой.
fn is_semver(text: &str) -> bool {
    let tags = |list: &str| list.split('.').all(|tag| !tag.is_empty() && tag.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'));
    let (rest, build) = text.split_once('+').map_or((text, None), |(rest, build)| (rest, Some(build)));
    let (core, label) = rest.split_once('-').map_or((rest, None), |(core, label)| (core, Some(label)));
    let number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) && (part == "0" || !part.starts_with('0'));
    core.split('.').count() == 3 && core.split('.').all(number) && label.is_none_or(tags) && build.is_none_or(tags)
}

/// Ответ шаблона схемы. Шаблонов немного, и каждый разобран вручную: так
/// программе не нужна библиотека регулярных выражений. `None` — шаблон незнаком.
pub fn pattern_matches(pattern: &str, text: &str) -> Option<bool> {
    let bytes = text.as_bytes();
    let lower = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let slug = |byte: &u8| lower(byte) || *byte == b'_' || *byte == b'-';
    Some(match pattern {
        "^[a-z0-9]+(-[a-z0-9]+)*$" => !text.is_empty() && text.split('-').all(|part| !part.is_empty() && part.bytes().all(|byte| lower(&byte))),
        _ if pattern.starts_with(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-") => is_semver(text),
        r"^[a-z0-9]+(?:-[a-z0-9]+)*\/[a-z0-9]+(?:-[a-z0-9]+)*$" => burnex_manifest::split_address(text).is_some(),
        r"\S" => text.chars().any(|symbol| !js_space(symbol)),
        "^[a-z][a-z0-9_-]*$" => bytes.first().is_some_and(u8::is_ascii_lowercase) && bytes.iter().all(slug),
        "^[a-z][a-z0-9_-]{0,63}$" => bytes.first().is_some_and(u8::is_ascii_lowercase) && bytes.iter().all(slug) && bytes.len() <= 64,
        "^[A-Z_][A-Z0-9_]*$" => {
            let upper = |byte: &u8| byte.is_ascii_uppercase() || *byte == b'_';
            bytes.first().is_some_and(upper) && bytes.iter().all(|byte| upper(byte) || byte.is_ascii_digit())
        }
        "^[A-Za-z_][A-Za-z0-9_]*$" => bytes.first().is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_') && bytes.iter().all(|byte| word(*byte)),
        "^(?!BURNEX_|STEPCAST_)" => !text.starts_with("BURNEX_") && !text.starts_with("STEPCAST_"),
        "^[A-Za-z0-9_-]+$" => !bytes.is_empty() && bytes.iter().all(|byte| word(*byte) || *byte == b'-'),
        r"^\.\S+$" => text.strip_prefix('.').is_some_and(|rest| !rest.is_empty() && !rest.chars().any(js_space)),
        "^[^.]+$" => !text.is_empty() && !text.contains('.'),
        r"^\$\{[^}]+\}$" => text.strip_prefix("${").and_then(|rest| rest.strip_suffix('}')).is_some_and(|inner| !inner.is_empty() && !inner.contains('}')),
        // Id решений и диаграмм черновика шага `discuss`: буква и номер без ведущего нуля.
        "^d[1-9][0-9]*$" | "^g[1-9][0-9]*$" => bytes.first() == pattern.as_bytes().get(1) && bytes.len() > 1 && bytes[1] != b'0' && bytes[1..].iter().all(u8::is_ascii_digit),
        _ => return None,
    })
}

fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn has_type(name: &str, value: &Value) -> bool {
    match name {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => false,
    }
}

/// Отказ именованной проверки строки, если проверка не пройдена.
/// `None` во внешнем слое — проверка незнакома.
fn rule_failure(rule: &str, text: &str) -> Option<Option<&'static str>> {
    let failure = match rule {
        "relative-path" if text.starts_with('/') => Some("Ожидается относительный путь от корня репозитория"),
        "relative-path" if text.split('/').any(|segment| segment == "..") => Some("Путь не может выходить за корень репозитория сегментом .."),
        "no-glob" if text.contains(['*', '?']) => Some("Путь не может содержать символы шаблона глоба (*, ?)"),
        "not-engine-variable" if text.starts_with("BURNEX_") || text.starts_with("STEPCAST_") => Some("env секрета не может начинаться с BURNEX_ или STEPCAST_: префикс принадлежит движку"),
        "step-name" if text.starts_with("./") || text.starts_with("../") || text.starts_with('/') => {
            Some("uses называет переиспользуемый шаг по имени, а не путь к файлу — для файла по пути есть шаг script")
        }
        "step-name" if text.contains('/') => Some("uses пока не поддерживает форму автор/имя — назовите один сегмент имени шага"),
        "step-name" if pattern_matches("^[a-z0-9]+(-[a-z0-9]+)*$", text) != Some(true) => Some("uses: имя шага — один сегмент из строчных латинских букв, цифр и дефисов"),
        "relative-path" | "no-glob" | "not-engine-variable" | "step-name" => None,
        _ => return None,
    };
    Some(failure)
}

/// Значение в виде, в котором его проверяют: строка с `x-trim` обрезана.
fn seen<'a>(rules: &serde_json::Map<String, Value>, value: &'a Value, holder: &'a mut Value) -> &'a Value {
    match value.as_str() {
        Some(text) if rules.get("x-trim") == Some(&Value::Bool(true)) => {
            *holder = Value::String(js_trim(text).to_string());
            holder
        }
        _ => value,
    }
}

/// Выполнено ли одно ключевое слово схемы. Незнакомое слово значение
/// отклоняет: молча пропустить правило опаснее, чем отказать.
fn holds(keyword: &str, rule: &Value, rules: &serde_json::Map<String, Value>, value: &Value) -> bool {
    let bound = |check: fn(f64, f64) -> bool| match (value.as_f64(), rule.as_f64()) {
        (Some(number), Some(limit)) => check(number, limit),
        _ => true,
    };
    let size = |length: Option<usize>, check: fn(usize, usize) -> bool| match (length, rule.as_u64()) {
        (Some(length), Some(limit)) => check(length, limit as usize),
        _ => true,
    };
    let every = |list: &Value, check: &dyn Fn(&Value) -> bool| list.as_array().is_some_and(|options| options.iter().all(check));
    let units = || value.as_str().map(|text| text.encode_utf16().count());
    match keyword {
        "$schema" | "description" | "title" | "x-trim" | "x-messages" => true,
        "type" => rule.as_str().is_some_and(|name| has_type(name, value)),
        "const" => same(rule, value),
        "enum" => rule.as_array().is_some_and(|options| options.iter().any(|option| same(option, value))),
        "anyOf" | "oneOf" => rule.as_array().is_some_and(|options| options.iter().any(|option| is_valid(option, value))),
        "allOf" => every(rule, &|option| is_valid(option, value)),
        "not" => !is_valid(rule, value),
        "minLength" => size(units(), |length, limit| length >= limit),
        "maxLength" => size(units(), |length, limit| length <= limit),
        "pattern" => match (value.as_str(), rule.as_str()) {
            (Some(text), Some(pattern)) => pattern_matches(pattern, text).unwrap_or(false),
            _ => true,
        },
        "x-rules" => value.as_str().is_none_or(|text| every(rule, &|name| name.as_str().and_then(|name| rule_failure(name, text)) == Some(None))),
        "minimum" => bound(|number, limit| number >= limit),
        "maximum" => bound(|number, limit| number <= limit),
        "exclusiveMinimum" => bound(|number, limit| number > limit),
        "exclusiveMaximum" => bound(|number, limit| number < limit),
        "minItems" => size(value.as_array().map(Vec::len), |length, limit| length >= limit),
        "maxItems" => size(value.as_array().map(Vec::len), |length, limit| length <= limit),
        "minProperties" => size(value.as_object().map(serde_json::Map::len), |length, limit| length >= limit),
        "items" => value.as_array().is_none_or(|items| items.iter().all(|item| is_valid(rule, item))),
        "required" => value.as_object().is_none_or(|fields| every(rule, &|name| name.as_str().is_some_and(|name| fields.contains_key(name)))),
        "propertyNames" => value.as_object().is_none_or(|fields| fields.keys().all(|name| is_valid(rule, &Value::String(name.clone())))),
        "properties" => match (value.as_object(), rule.as_object()) {
            (Some(fields), Some(declared)) => declared.iter().all(|(name, inner)| fields.get(name).is_none_or(|field| is_valid(inner, field))),
            _ => true,
        },
        "additionalProperties" => value.as_object().is_none_or(|fields| undeclared(rules, fields).all(|(_, field)| is_valid(rule, field))),
        _ => false,
    }
}

/// Поля объекта, не названные в `properties`.
fn undeclared<'a>(rules: &'a serde_json::Map<String, Value>, fields: &'a serde_json::Map<String, Value>) -> impl Iterator<Item = (&'a String, &'a Value)> {
    let declared = rules.get("properties").and_then(Value::as_object);
    fields.iter().filter(move |(name, _)| !declared.is_some_and(|known| known.contains_key(*name)))
}

/// Проходит ли значение схему.
pub fn is_valid(schema: &Value, value: &Value) -> bool {
    let rules = match schema {
        Value::Bool(pass) => return *pass,
        Value::Object(rules) => rules,
        _ => return false,
    };
    let mut holder = Value::Null;
    let value = seen(rules, value, &mut holder);
    rules.iter().all(|(keyword, rule)| holds(keyword, rule, rules, value))
}

/// Значение, каким его отдаёт разбор: строки с `x-trim` обрезаны. Вызывается
/// для значения, которое схему проходит.
pub fn normalized(schema: &Value, value: &Value) -> Value {
    let Some(rules) = schema.as_object() else { return value.clone() };
    let mut holder = Value::Null;
    let mut result = seen(rules, value, &mut holder).clone();
    let branches = rules.get("allOf").and_then(Value::as_array).into_iter().flatten();
    let chosen = rules.get("anyOf").and_then(Value::as_array).and_then(|options| options.iter().find(|option| is_valid(option, &result)));
    for branch in branches.chain(chosen) {
        result = normalized(branch, &result);
    }
    match &mut result {
        Value::Object(fields) => {
            let declared = rules.get("properties").and_then(Value::as_object);
            for (name, field) in fields.iter_mut() {
                if let Some(inner) = declared.and_then(|known| known.get(name)).or_else(|| rules.get("additionalProperties")) {
                    *field = normalized(inner, field);
                }
            }
            // Разбор отдаёт объявленные поля в порядке схемы, а не документа.
            if let Some(declared) = declared {
                let mut ordered = serde_json::Map::new();
                for name in declared.keys() {
                    if let Some(field) = fields.shift_remove(name) {
                        ordered.insert(name.clone(), field);
                    }
                }
                ordered.extend(std::mem::take(fields));
                *fields = ordered;
            }
        }
        Value::Array(items) => {
            if let Some(inner) = rules.get("items") {
                items.iter_mut().for_each(|item| *item = normalized(inner, item));
            }
        }
        _ => {}
    }
    result
}

/// Отказ схемы: что не так и где.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    /// Путь через точку; `None` — корень документа.
    pub at: Option<String>,
}

struct Issue {
    path: Vec<String>,
    message: String,
    /// Незнакомые ключи, если отказ о них.
    unknown_keys: Vec<String>,
}

const SHAPELESS: &str = "значение не подходит под схему";

/// Вид значения словами нынешнего движка.
fn kind_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// Отказ ключевого слова теми же словами, какими его называет нынешний движок;
/// для слов без устоявшегося текста — общая фраза.
fn wording(keyword: &str, rule: &Value, rules: &serde_json::Map<String, Value>, value: Option<&Value>) -> String {
    let quoted = |option: &Value| option.to_string();
    match keyword {
        "type" => {
            let expected = match rule.as_str() {
                Some("object") if !rules.contains_key("properties") && rules.contains_key("additionalProperties") => "record",
                Some("integer") if value.is_some_and(Value::is_number) => "int",
                Some("integer") => "number",
                Some(name) => name,
                None => return SHAPELESS.to_string(),
            };
            format!("Invalid input: expected {expected}, received {}", kind_name(value))
        }
        "const" => format!("Invalid input: expected {}", quoted(rule)),
        "enum" => format!("Invalid option: expected one of {}", rule.as_array().into_iter().flatten().map(quoted).collect::<Vec<_>>().join("|")),
        "minItems" => format!("Too small: expected array to have >={rule} items"),
        "minimum" => format!("Too small: expected number to be >={rule}"),
        "exclusiveMinimum" => format!("Too small: expected number to be >{rule}"),
        "maximum" => format!("Too big: expected number to be <={rule}"),
        "minLength" => format!("Too small: expected string to have >={rule} characters"),
        "pattern" => {
            let pattern = rule.as_str().unwrap_or_default();
            let own = rules.get("x-messages").and_then(|messages| messages.get(pattern)).and_then(Value::as_str);
            own.map_or_else(|| format!("Invalid string: must match pattern /{pattern}/"), str::to_string)
        }
        _ => SHAPELESS.to_string(),
    }
}

/// Отказ схемы на отсутствующем обязательном ключе.
fn missing(schema: &Value) -> String {
    let Some(rules) = schema.as_object() else { return SHAPELESS.to_string() };
    if let Some([inner, Value::Object(null)]) = rules.get("anyOf").and_then(Value::as_array).map(Vec::as_slice)
        && null.get("type").is_some_and(|name| name == "null")
    {
        return missing(inner);
    }
    ["type", "const", "enum"].iter().find_map(|keyword| rules.get(*keyword).map(|rule| wording(keyword, rule, rules, None))).unwrap_or_else(|| SHAPELESS.to_string())
}

fn collect(schema: &Value, value: &Value, path: &[String], issues: &mut Vec<Issue>) {
    let Some(rules) = schema.as_object() else {
        if schema == &Value::Bool(false) {
            issues.push(Issue { path: path.to_vec(), message: SHAPELESS.to_string(), unknown_keys: Vec::new() });
        }
        return;
    };
    let mut holder = Value::Null;
    let value = seen(rules, value, &mut holder);
    let under = |name: &str| [path, &[name.to_string()]].concat();
    let before = issues.len();
    for (keyword, rule) in rules {
        match (keyword.as_str(), value) {
            ("properties", Value::Object(fields)) => {
                // Отсутствие обязательного ключа называется в очереди ключей схемы, а не после них.
                let required = |name: &str| rules.get("required").and_then(Value::as_array).is_some_and(|names| names.iter().any(|known| known == name));
                for (name, inner) in rule.as_object().into_iter().flatten() {
                    match fields.get(name) {
                        Some(field) => collect(inner, field, &under(name), issues),
                        None if required(name) => issues.push(Issue { path: under(name), message: missing(inner), unknown_keys: Vec::new() }),
                        None => {}
                    }
                }
            }
            ("additionalProperties", Value::Object(fields)) => {
                let extra: Vec<(&String, &Value)> = undeclared(rules, fields).collect();
                if rule == &Value::Bool(false) && !extra.is_empty() {
                    let keys: Vec<&str> = extra.iter().map(|(name, _)| name.as_str()).collect();
                    let noun = if keys.len() == 1 { "неизвестный ключ" } else { "неизвестные ключи" };
                    issues.push(Issue { path: path.to_vec(), message: format!("{noun} {}", keys.join(", ")), unknown_keys: keys.iter().map(|key| key.to_string()).collect() });
                } else {
                    // Значение под негодным ключом не разбирается: отказ — сам ключ.
                    let named = |name: &str| rules.get("propertyNames").is_none_or(|names| is_valid(names, &Value::String(name.to_string())));
                    extra.iter().filter(|(name, _)| named(name)).for_each(|(name, field)| collect(rule, field, &under(name), issues));
                }
            }
            ("propertyNames", Value::Object(fields)) => fields.keys().for_each(|name| collect(rule, &Value::String(name.clone()), &under(name), issues)),
            ("items", Value::Array(items)) => items.iter().enumerate().for_each(|(index, item)| collect(rule, item, &under(&index.to_string()), issues)),
            ("required", Value::Object(fields)) => {
                let declared = |name: &str| rules.get("properties").is_some_and(|known| known.get(name).is_some());
                for name in rule.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|name| !fields.contains_key(*name) && !declared(name)) {
                    issues.push(Issue { path: under(name), message: missing(&Value::Null), unknown_keys: Vec::new() });
                }
            }
            ("allOf", _) => rule.as_array().into_iter().flatten().for_each(|option| collect(option, value, path, issues)),
            ("anyOf" | "oneOf", _) if !holds(keyword, rule, rules, value) => {
                // Как нынешний движок: из ветвей объединения берётся та, где замечаний меньше, при равенстве — где они глубже.
                // Ветвь `null` — пометка «можно не задавать»: о негодном значении говорит вторая ветвь.
                let mut best: Option<Vec<Issue>> = None;
                for option in rule.as_array().into_iter().flatten().filter(|option| option["type"] != "null") {
                    let mut branch = Vec::new();
                    collect(option, value, path, &mut branch);
                    let depth = |issues: &[Issue]| issues.iter().map(|issue| issue.path.len()).max().unwrap_or(0);
                    let better = best.as_ref().is_none_or(|current| branch.len() < current.len() || (branch.len() == current.len() && depth(&branch) > depth(current)));
                    if !branch.is_empty() && better {
                        best = Some(branch);
                    }
                }
                issues.extend(best.unwrap_or_default());
            }
            ("x-rules", Value::String(text)) => {
                for failure in rule.as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(|name| rule_failure(name, text).flatten()) {
                    issues.push(Issue { path: path.to_vec(), message: failure.to_string(), unknown_keys: Vec::new() });
                }
            }
            // У значения с перечнем допустимых отказ называет перечень, а не вид.
            ("type", _) if rules.contains_key("const") || rules.contains_key("enum") => {}
            _ if !holds(keyword, rule, rules, value) => issues.push(Issue { path: path.to_vec(), message: wording(keyword, rule, rules, Some(value)), unknown_keys: Vec::new() }),
            _ => {}
        }
        // Значение не того вида дальше не разбирается: остальные замечания были бы шумом.
        if keyword == "type" && issues.len() > before {
            return;
        }
    }
}

/// Первый по важности отказ схемы: незнакомый ключ важнее прочих, дальше — самый глубокий.
pub fn explain(schema: &Value, value: &Value) -> Option<Failure> {
    let mut issues = Vec::new();
    collect(schema, value, &[], &mut issues);
    let mut best: Option<&Issue> = None;
    for issue in &issues {
        if best.is_none_or(|current| (!issue.unknown_keys.is_empty(), issue.path.len()) > (!current.unknown_keys.is_empty(), current.path.len())) {
            best = Some(issue);
        }
    }
    best.map(|issue| Failure { message: issue.message.clone(), at: (!issue.path.is_empty()).then(|| issue.path.join(".")) })
}

/// Первый отказ схемы в порядке её полей, словами самой библиотеки схем: так экраны называют негодное тело запроса.
pub fn first_failure(schema: &Value, value: &Value) -> Option<Failure> {
    let mut issues = Vec::new();
    collect(schema, value, &[], &mut issues);
    let issue = issues.into_iter().next()?;
    let keys: Vec<String> = issue.unknown_keys.iter().map(|key| format!("\"{key}\"")).collect();
    let message = match keys.len() {
        0 => issue.message,
        1 => format!("Unrecognized key: {}", keys[0]),
        _ => format!("Unrecognized keys: {}", keys.join(", ")),
    };
    Some(Failure { message, at: (!issue.path.is_empty()).then(|| issue.path.join(".")) })
}
