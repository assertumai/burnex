//! `burnex backlog list|pick|finish|settle|add|show` — очередь улучшений
//! (`commands/backlog.ts`). Вывод, коды возврата и файл на диске те же, что у Node.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use burnex_base::units::js_to_number;
use burnex_journal::{atomic_write, clock, find_project_root, short_run_id};
use serde_json::{Map, Value, json};

use crate::edit::{insert_item, with_fields, without_fields};
use crate::file::{FinishOutcome, archived_path_for, finish_item, parse_backlog_file, read_archived_entries, read_backlog_file, write_backlog_file};
use crate::lock::{LockWait, with_backlog_lock};
use crate::parse::Entry;
use burnex_document::config::resolve::{Resolved, has_foreign_plugins};

use crate::runs::{ProjectRuns, config, js_key_order, merge_job_data, runs_root};
use crate::select::{DEFAULT_STALE_HOURS, OwnerState, Selection, check_needs, declares_needs, missing_refs, needs_met, parse_moment, parse_run_owner, run_owner, statuses, unmet_needs};
use crate::text::{Fail, Kind, Res, basename, dirname, is_kebab, join, node_io_message, read_text, relative, resolve, trim, utf16_len};

const ACTIONS: [&str; 6] = ["list", "pick", "finish", "settle", "add", "show"];

/// Единая причина `settle`: различимые причины несведения проставляет само сведение дорожек.
const SETTLE_REASON: &str = "заход до сведения дорожки не дошёл";

/// Статусы, с которыми пункт можно завести: исход и работу проставляет петля, не автор.
const ADD_STATUSES: [&str; 2] = ["todo", "postponed"];

/// Флаги команды в порядке справки: имя, числовой ли, описание.
const FLAGS: [(&str, bool, &str); 19] = [
    ("file", false, "путь к файлу очереди, по умолчанию backlog.md в рабочем каталоге"),
    ("slots", true, "pick: сколько пунктов взять за раз, по умолчанию 1"),
    ("lanes", false, "pick: раздать по дорожкам, имена через запятую — a,b"),
    ("only", false, "pick: взять именно этот пункт по слагу, а не первый свободный по очерёдности"),
    ("stale-hours", true, "pick: порог давности зависшего in_progress в часах, по умолчанию 6; для пунктов без владельца или с владельцем, о котором не судить"),
    ("run-dir", false, "pick --lanes: каталог для файлов item-<дорожка>.json на каждую заполненную дорожку; settle: тот же каталог, обязателен; show: записать пункт в item-a.json этого каталога"),
    ("owner", false, "pick: записать владельца пункта run:<id прогона>; finish: проставить исход, только если пункт не забран другим прогоном"),
    ("status", false, "finish: исход done либо failed; add: статус нового пункта, todo (по умолчанию) либо postponed"),
    ("title", false, "add: заголовок пункта, обязателен"),
    ("why", false, "add: зачем пункт нужен, обязателен"),
    ("done-when", false, "add: по чему пункт признаётся выполненным, обязателен"),
    ("group", false, "add: слаг группы смежности"),
    ("track", false, "add: метка веса, например express"),
    ("repos", false, "add: репозитории пункта через запятую, . — корень; без ключа пункт относится к корню"),
    ("needs", false, "add: слаги зависимостей через запятую"),
    ("goal", false, "add: путь файла цели от каталога очереди"),
    ("details", false, "add: пути файлов подробностей через запятую"),
    ("after", false, "add: поставить пункт сразу за этим пунктом, по умолчанию в конец"),
    ("reason", false, "finish --status failed: причина отказа"),
];

fn usage() -> String {
    let mut lines = vec!["  burnex backlog <action> <slug> — вести очередь улучшений backlog.md: list|pick|finish|settle|add|show, см. docs/backlog.md".to_string()];
    lines.extend(FLAGS.iter().map(|(flag, _, description)| format!("      --{flag} — {description}")));
    lines.join("\n")
}

enum Flag {
    Text(String),
    Number(f64),
}

struct Args {
    positional: Vec<String>,
    flags: HashMap<&'static str, Flag>,
}

impl Args {
    fn text(&self, name: &str) -> Option<&str> {
        match self.flags.get(name) {
            Some(Flag::Text(value)) => Some(value),
            _ => None,
        }
    }

    fn number(&self, name: &str) -> Option<f64> {
        match self.flags.get(name) {
            Some(Flag::Number(value)) => Some(*value),
            _ => None,
        }
    }
}

/// Разбор доводов по правилам `parseArgs` (`kernel/cli/args.ts`).
fn parse_args(argv: &[String]) -> Res<Args> {
    let mut args = Args { positional: Vec::new(), flags: HashMap::new() };
    let mut rest = argv.iter().peekable();
    while let Some(token) = rest.next() {
        if !token.starts_with('-') {
            args.positional.push(token.clone());
            continue;
        }
        let (raw_name, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (token.as_str(), None),
        };
        let name = raw_name.strip_prefix("--").or_else(|| raw_name.strip_prefix('-')).unwrap_or(raw_name);
        let Some((name, numeric, _)) = FLAGS.iter().find(|(flag, _, _)| *flag == name) else {
            return Err(Fail::new(format!("Неизвестный флаг --{name} у команды backlog")).hint(usage()));
        };
        let value = match inline {
            Some(value) => value,
            None => match rest.next_if(|next| !next.starts_with('-')) {
                Some(next) => next.clone(),
                None => return Err(Fail::new(format!("Флаг --{name} требует значения"))),
            },
        };
        if *numeric {
            let parsed = js_to_number(&value);
            if !parsed.is_finite() {
                return Err(Fail::new(format!("Флаг --{name} требует числа, получено {value}")));
            }
            args.flags.insert(*name, Flag::Number(parsed));
        } else {
            args.flags.insert(*name, Flag::Text(value));
        }
    }
    if args.positional.len() > 2 {
        return Err(Fail::new(format!("Команда backlog принимает не больше 2 позиционных аргументов, получено {}", args.positional.len())).hint(usage()));
    }
    Ok(args)
}

/// Куда команда пишет и что берёт из окружения процесса.
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// Каталог работы идущего шага (`BURNEX_JOB_DIR`): туда `pick --lanes` публикует подпись выбора.
    pub job_dir: Option<String>,
    /// Дом пользователя: от него разворачивается `~` в конфигурации.
    pub user_home: PathBuf,
}

struct Call<'a, 'b> {
    args: Args,
    file: String,
    cwd: String,
    burnex_home: &'a Path,
    /// Действующая конфигурация проекта в рабочем каталоге.
    config: &'a Resolved,
    io: &'a mut Io<'b>,
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn internal(error: impl std::fmt::Display) -> Fail {
    Fail::new(error.to_string()).kind(Kind::Internal)
}

/// Вызов, который Rust целиком исполнить не берётся: его ведёт Node.
fn defer() -> Fail {
    Fail::new("вызов отдан Node").kind(Kind::Defer)
}

impl Call<'_, '_> {
    fn out(&mut self, line: &str) {
        let _ = writeln!(self.io.out, "{line}");
    }

    fn err(&mut self, line: &str) {
        let _ = writeln!(self.io.err, "{line}");
    }

    fn slug(&self) -> Option<&str> {
        self.args.positional.get(1).map(String::as_str)
    }

    /// Ключ `--owner`: владелец-прогон `run:<id>`. Неверная форма — ошибка до захвата очереди.
    fn owner_flag(&self) -> Res<Option<String>> {
        match self.args.text("owner") {
            Some(owner) if parse_run_owner(owner).is_none() => {
                Err(Fail::new(format!("ключ --owner требует владельца вида run:<id прогона>, получено «{owner}»")).hint("идентификатор прогона — непустой, без пробелов и /"))
            }
            owner => Ok(owner.map(str::to_string)),
        }
    }

    /// Прогоны проекта, в котором лежит файл очереди.
    fn project_runs(&self) -> Res<ProjectRuns> {
        Ok(ProjectRuns::new(runs_root(self.config, self.burnex_home)?, &find_project_root(Path::new(dirname(&self.file)))))
    }

    /// Проверить связи `needs` и вернуть статусы зависимостей; `None`, когда ни
    /// один пункт зависимостей не объявил, — тогда архив не читается.
    fn checked_statuses(&self, entries: &[Entry]) -> Res<Option<HashMap<String, String>>> {
        if !declares_needs(entries) {
            return Ok(None);
        }
        let archived = read_archived_entries(&self.file)?;
        check_needs(entries, &archived).map_err(|error| error.file(&self.file))?;
        Ok(Some(statuses(entries, &archived)))
    }

    fn list(&mut self) -> Res<i32> {
        let entries = parse_backlog_file(&self.file, &read_backlog_file(&self.file)?)?;
        self.checked_statuses(&entries)?;
        self.out(&pretty(&Value::Array(entries.iter().map(Entry::record).collect())));
        Ok(0)
    }

    fn pick(&mut self) -> Res<i32> {
        let stale_hours = self.args.number("stale-hours").unwrap_or(DEFAULT_STALE_HOURS);
        if stale_hours <= 0.0 {
            return Err(Fail::new("ключ --stale-hours требует положительного числа"));
        }
        let stale_ms = stale_hours * 3_600_000.0;
        let now_ms = clock::now_ms();
        let owner = self.owner_flag()?;

        if let Some(lanes) = self.args.text("lanes").map(str::to_string) {
            // Формы выдачи не смешиваются: у `--lanes` число пунктов задаёт перечень дорожек.
            if self.args.flags.contains_key("slots") {
                return Err(Fail::new("ключи --lanes и --slots взаимно исключают друг друга: форма выдачи одна"));
            }
            return self.pick_lanes(&lanes, owner.as_deref(), now_ms, stale_ms);
        }

        let slots = self.args.number("slots").unwrap_or(1.0);
        if slots.fract() != 0.0 || slots <= 0.0 {
            return Err(Fail::new("ключ --slots требует целого положительного числа"));
        }
        let chosen = self.claim(slots as usize, owner.as_deref(), now_ms, stale_ms)?;
        self.out(&pretty(&Value::Array(chosen.iter().map(Entry::record).collect())));
        Ok(0)
    }

    /// Выбрать пункты и пометить их `in_progress` одним захватом очереди: иначе
    /// два параллельных `pick` выдают один пункт дважды.
    fn claim(&mut self, count: usize, owner: Option<&str>, now_ms: i64, stale_ms: f64) -> Res<Vec<Entry>> {
        let file = self.file.clone();
        with_backlog_lock(&file, "backlog pick", LockWait::default(), || {
            let text = read_backlog_file(&file)?;
            let entries = parse_backlog_file(&file, &text)?;
            // Момент взятия в записи, которую этот движок не разбирает, — дело Node.
            if entries.iter().any(|entry| entry.data.status == "in_progress" && entry.data.started_at.as_deref().is_some_and(|started| !started.is_empty() && parse_moment(started).is_none())) {
                return Err(defer());
            }
            let statuses = self.checked_statuses(&entries)?;
            let owners = self.judge_owners(&entries);
            let selection = Selection { now_ms, stale_ms, owners: owners.as_ref() };
            let only = self.args.text("only").map(str::to_string);
            // Материалы пункта отсчитываются от каталога файла очереди.
            let queue_dir = dirname(&file).to_string();

            // Названный пункт проверяется до отбора: «пункта нет» и «пункт занят» —
            // разные беды, и обе обязаны прозвучать словами.
            if let Some(only) = &only {
                let Some(named) = entries.iter().find(|entry| &entry.slug == only) else {
                    return Err(Fail::new(format!("пункт «{only}» в очереди не найден")).file(&file).at(only));
                };
                if !selection.is_free(named) {
                    return Err(Fail::new(format!("пункт «{only}» не свободен: status {}", named.data.status)).file(&file).at(only).hint("свободны todo, in_progress мёртвого владельца и зависший in_progress без владельца"));
                }
                if let Some(statuses) = statuses.as_ref().filter(|statuses| !needs_met(named, statuses)) {
                    let unmet: Vec<String> = unmet_needs(named, statuses).iter().map(|(slug, status)| format!("{slug} ({status})")).collect();
                    return Err(Fail::new(format!("пункт «{only}» ждёт зависимостей: {}", unmet.join(", "))).file(&file).at(only).hint("зависимость выполняет только статус done"));
                }
                let missing = missing_refs(named, &queue_dir);
                if !missing.is_empty() {
                    return Err(Fail::new(format!("пункт «{only}» назвал материалы, которых нет: {}", missing.join(", "))).file(&file).at(only).hint(format!("пути отсчитываются от каталога очереди {queue_dir}")));
                }
            }

            let mut skipped = Vec::new();
            let chosen: Vec<Entry> = selection
                .select(&entries, count, only.as_deref(), statuses.as_ref(), &queue_dir, |entry, missing| skipped.push(format!("backlog pick: пункт «{}» пропущен: нет файла {} (goal/details)", entry.slug, missing[0])))
                .into_iter()
                .cloned()
                .collect();
            for line in skipped {
                self.err(&line);
            }
            if !chosen.is_empty() {
                write_backlog_file(&file, &apply_pick(&text, &chosen, &clock::iso(now_ms), owner)?)?;
            }
            Ok(chosen)
        })
    }

    /// Суд о владельцах — только когда в очереди есть `in_progress` с `claimed_by`.
    /// Отказ конфигурации не останавливает `pick`: все владельцы тогда «не
    /// судимы», то есть действует прежний порог давности.
    fn judge_owners(&mut self, entries: &[Entry]) -> Option<HashMap<String, OwnerState>> {
        let owners: Vec<&str> = entries.iter().filter(|entry| entry.data.status == "in_progress").filter_map(|entry| entry.data.claimed_by.as_deref()).collect();
        if owners.is_empty() {
            return None;
        }
        match self.project_runs() {
            Ok(runs) => Some(runs.judge(owners.into_iter())),
            Err(error) => {
                self.err(&format!("backlog pick: владельцы пунктов не проверены, действует порог давности: {}", error.message));
                Some(HashMap::new())
            }
        }
    }

    fn pick_lanes(&mut self, lanes: &str, owner: Option<&str>, now_ms: i64, stale_ms: f64) -> Res<i32> {
        let lanes = parse_lanes(lanes)?;
        // Каталог дорожек готов до правки очереди и до захвата: отказ подготовки
        // не должен оставить пункты `in_progress` без каталога.
        let run_dir = self.args.text("run-dir").map(|dir| resolve(&self.cwd, dir));
        if let Some(run_dir) = &run_dir {
            prepare_run_dir(run_dir)?;
        }

        let chosen = self.claim(lanes.len(), owner, now_ms, stale_ms)?;

        let mut result = Map::new();
        for (index, lane) in lanes.iter().enumerate() {
            let Some(entry) = chosen.get(index) else {
                result.insert(lane.to_string(), json!({ "filled": false, "slug": "", "title": "", "group": "", "track": "", "item": null }));
                continue;
            };
            let record = entry.record();
            result.insert(lane.to_string(), json!({ "filled": true, "slug": record["slug"], "title": record["title"], "group": record["group"], "track": record["track"], "item": record }));
            if let Some(run_dir) = &run_dir {
                atomic_write(Path::new(&join(run_dir, &format!("item-{lane}.json"))), &format!("{}\n", pretty(&record))).map_err(|error| internal(format!("{error:#}")))?;
            }
        }

        self.publish_picked_titles(&lanes, &chosen);
        self.out(&pretty(&json!({ "lanes": js_key_order(result) })));
        Ok(0)
    }

    /// Опубликовать выбранные пункты данными работы — только когда команда
    /// исполняется внутри шага прогона. Заголовок и слаг пишутся по ключу на
    /// дорожку, а `title` без суффикса склеивается из заполненных дорожек.
    /// Отказ публикации не отменяет выбор: пункты уже помечены в очереди.
    fn publish_picked_titles(&mut self, lanes: &[&str], chosen: &[Entry]) {
        let Some(job_dir) = self.io.job_dir.clone().filter(|dir| !trim(dir).is_empty()) else { return };
        let mut patch = Vec::new();
        let mut titles = Vec::new();
        for (lane, entry) in lanes.iter().zip(chosen) {
            patch.push((format!("slug-{lane}"), entry.slug.clone()));
            patch.push((format!("title-{lane}"), entry.data.title.clone()));
            titles.push(entry.data.title.as_str());
        }
        patch.push(("title".to_string(), if titles.is_empty() { "свободных пунктов нет".to_string() } else { format!("Выбрано: {}", titles.join("; ")) }));
        if let Err(error) = merge_job_data(&resolve(&self.cwd, &job_dir), &patch) {
            self.err(&format!("backlog pick: подпись выбора не опубликована: {}", error.message));
        }
    }

    fn finish(&mut self) -> Res<i32> {
        let Some(slug) = self.slug().map(str::to_string) else {
            return Err(Fail::new("finish требует слаг пункта первым позиционным аргументом"));
        };
        let status = match self.args.text("status") {
            Some(status @ ("done" | "failed")) => status.to_string(),
            _ => return Err(Fail::new("ключ --status требует значения done либо failed")),
        };
        let reason = self.args.text("reason").map(str::to_string);
        if status == "failed" && reason.as_deref().is_none_or(|reason| trim(reason).is_empty()) {
            return Err(Fail::new("исход failed требует ключа --reason с причиной"));
        }
        let owner = self.owner_flag()?;

        // Забранный другим прогоном пункт — не отказ: закрывающий шаг не должен
        // валить прогон из-за того, что работу у него забрали. Причина слышна в stderr.
        let foreign = match owner.as_deref().and_then(parse_run_owner) {
            None => finish_item(&self.file, "backlog finish", &slug, &status, reason.as_deref(), None)?.1,
            Some(run_id) => {
                let mut is_own = self.run_finish_owner(run_id);
                finish_item(&self.file, "backlog finish", &slug, &status, reason.as_deref(), Some(&mut is_own))?.1
            }
        };
        if let (Some(claimed_by), Some(owner)) = (foreign, owner) {
            self.err(&format!("backlog finish: пункт «{slug}» не тронут: им владеет {claimed_by}, а не {owner}"));
        }
        Ok(0)
    }

    /// «Свой» для исхода от имени прогона `run_id`. Владелец, равный
    /// `run:<run_id>`, свой сразу; конфигурация и журнал читаются лишь ради
    /// родства по `resumed_from` — когда владелец пункта иной.
    fn run_finish_owner(&self, run_id: &str) -> impl FnMut(&str) -> Res<bool> {
        let own = run_owner(run_id);
        let run_id = run_id.to_string();
        let mut kinship: Option<ProjectRuns> = None;
        move |claimed_by| {
            if claimed_by == own {
                return Ok(true);
            }
            if kinship.is_none() {
                kinship = Some(self.project_runs()?);
            }
            Ok(kinship.as_ref().is_some_and(|runs| runs.is_own(claimed_by, &run_id)))
        }
    }

    /// Значение ключа `add`. Пустая строка — не «нет ключа», а ошибка вызова.
    fn add_value(&self, name: &str, required: bool) -> Res<Option<String>> {
        match self.args.text(name) {
            None if required => Err(Fail::new(format!("add требует ключа --{name}"))),
            None => Ok(None),
            Some(raw) if trim(raw).is_empty() => Err(Fail::new(format!("ключ --{name} требует непустого значения"))),
            Some(raw) => Ok(Some(trim(raw).to_string())),
        }
    }

    /// Завести пункт. Чтение, все проверки и запись идут под одним lock'ом, а
    /// запись — только когда итоговый файл разобран теми же читателями.
    fn add(&mut self) -> Res<i32> {
        let Some(slug) = self.slug().map(str::to_string) else {
            return Err(Fail::new("add требует слаг пункта первым позиционным аргументом"));
        };
        if !is_kebab(&slug) {
            return Err(Fail::new(format!("слаг «{slug}» не является слагом в kebab-case")));
        }
        let status = self.args.text("status").unwrap_or("todo").to_string();
        if !ADD_STATUSES.contains(&status.as_str()) {
            return Err(Fail::new(format!("ключ --status у add принимает {}, получено «{status}»", ADD_STATUSES.join(" либо "))));
        }
        let after = self.add_value("after", false)?;
        let mut fields: Vec<(&str, String)> = vec![("status", status)];
        for (flag, field, required) in
            [("title", "title", true), ("group", "group", false), ("track", "track", false), ("repos", "repos", false), ("needs", "needs", false), ("goal", "goal", false), ("details", "details", false), ("why", "why", true), ("done-when", "done_when", true)]
        {
            if let Some(value) = self.add_value(flag, required)? {
                fields.push((field, value));
            }
        }
        let fields: Vec<(&str, &str)> = fields.iter().map(|(name, value)| (*name, value.as_str())).collect();

        let file = &self.file;
        with_backlog_lock(file, "backlog add", LockWait::default(), || {
            let text = read_backlog_file(file)?;
            if parse_backlog_file(file, &text)?.iter().any(|entry| entry.slug == slug) {
                return Err(Fail::new(format!("пункт «{slug}» уже есть в очереди")).file(file).at(&slug));
            }
            let archived = read_archived_entries(file)?;
            if archived.iter().any(|entry| entry.slug == slug) {
                return Err(Fail::new(format!("пункт «{slug}» уже есть в архиве очереди")).file(&archived_path_for(file)).at(&slug));
            }
            let next = insert_item(&text, &slug, &fields, after.as_deref()).map_err(|error| error.file(file))?;
            let added = parse_backlog_file(file, &next)?;
            check_needs(&added, &archived)?;
            let queue_dir = dirname(file);
            let missing = added.iter().find(|entry| entry.slug == slug).map(|created| missing_refs(created, queue_dir)).unwrap_or_default();
            if !missing.is_empty() {
                return Err(Fail::new(format!("пункт «{slug}» назвал материалы, которых нет: {}", missing.join(", "))).file(file).at(&slug).hint(format!("пути отсчитываются от каталога очереди {queue_dir}")));
            }
            write_backlog_file(file, &next)
        })?;
        Ok(0)
    }

    /// Запись одного пункта. Очередь не правится и не блокируется. Файл дорожки
    /// пишется после успешного поиска.
    fn show(&mut self) -> Res<i32> {
        let Some(slug) = self.slug().map(str::to_string) else {
            return Err(Fail::new("show требует слаг пункта первым позиционным аргументом"));
        };
        let entries = parse_backlog_file(&self.file, &read_backlog_file(&self.file)?)?;
        let Some(found) = entries.iter().find(|entry| entry.slug == slug) else {
            return Err(Fail::new(format!("пункт «{slug}» в очереди не найден")).file(&self.file).at(&slug));
        };
        let json = pretty(&found.record());
        if let Some(declared) = self.args.text("run-dir") {
            let run_dir = resolve(&self.cwd, declared);
            prepare_run_dir(&run_dir)?;
            atomic_write(Path::new(&join(&run_dir, "item-a.json")), &format!("{json}\n")).map_err(|error| internal(format!("{error:#}")))?;
        }
        self.out(&json);
        Ok(0)
    }

    /// Закрытие захода: каждому пункту, взятому в прогон (файлы
    /// `item-<дорожка>.json` каталога прогона) и оставшемуся без исхода,
    /// проставляется `failed` с единой причиной.
    fn settle(&mut self) -> Res<i32> {
        let Some(run_dir) = self.args.text("run-dir").map(|dir| resolve(&self.cwd, dir)) else {
            return Err(Fail::new("ключ --run-dir обязателен для settle"));
        };
        if !Path::new(&run_dir).exists() {
            return Err(Fail::new(format!("каталог прогона не найден: {run_dir}")).file(&run_dir));
        }
        let lanes = taken_lanes(&run_dir);
        if lanes.is_empty() {
            self.out("пункты очереди не брались — проставлять нечего");
            return Ok(0);
        }

        // Исход проставляется от имени прогона, чей каталог закрывается: пункт,
        // перехваченный другим прогоном, чужой заход не закрывает.
        let run_id = basename(&run_dir).to_string();
        let (mut settled, mut foreign) = (0, 0);
        for lane in &lanes {
            let slug = read_lane_slug(&run_dir, lane)?;
            let outcome = {
                let mut is_own = self.run_finish_owner(&run_id);
                finish_item(&self.file, "backlog settle", &slug, "failed", Some(SETTLE_REASON), Some(&mut is_own))?.0
            };
            match outcome {
                // Пункт с уже проставленным исходом не трогается: settle
                // закрывает заход, а не переписывает его результат.
                FinishOutcome::AlreadyFinal => {}
                FinishOutcome::ForeignOwner => {
                    foreign += 1;
                    self.out(&format!("пункт «{slug}» (дорожка {lane}) пропущен: его забрал другой прогон, исход не проставлен"));
                }
                FinishOutcome::Set => {
                    settled += 1;
                    self.out(&format!("пункт «{slug}» (дорожка {lane}) помечен failed: {SETTLE_REASON}"));
                }
            }
        }

        if settled == 0 {
            if foreign == 0 {
                self.out("все взятые пункты уже свели свой исход — проставлять нечего");
            } else {
                self.out(&format!("проставлять нечего: забранных другим прогоном пунктов {foreign}, остальные уже свели свой исход"));
            }
            return Ok(0);
        }

        // Коммит адресован файлу очереди в том репозитории, где он лежит, — не
        // индексу целиком: отметка исхода обязана пережить восстановление дерева.
        let nested = self.config.config.project.nested_repos.clone().unwrap_or_default();
        let rel_dir = nested_repo_of(&nested, &relative(&self.cwd, &self.file));
        let repo_dir = match &rel_dir {
            Some(rel_dir) => join(&self.cwd, rel_dir),
            None => self.cwd.clone(),
        };
        let message = format!("backlog: исходы дорожек прогона {}", short_run_id(&run_id));
        let committed = commit_path(&repo_dir, &relative(&repo_dir, &self.file), &message)?;
        self.out(&if committed {
            format!("правка очереди закоммичена в {}", rel_dir.as_deref().unwrap_or("."))
        } else {
            "правка очереди не закоммичена: файл не отслеживается репозиторием или лежит вне его".to_string()
        });
        Ok(0)
    }
}

fn parse_lanes(raw: &str) -> Res<Vec<&str>> {
    let lanes: Vec<&str> = raw.split(',').map(trim).collect();
    if lanes.iter().any(|lane| lane.is_empty()) {
        return Err(Fail::new("ключ --lanes требует непустого перечня имён через запятую"));
    }
    if let Some(lane) = lanes.iter().find(|lane| !is_kebab(lane)) {
        return Err(Fail::new(format!("имя дорожки «{lane}» не является слагом в kebab-case")));
    }
    if lanes.iter().enumerate().any(|(index, lane)| lanes[..index].contains(lane)) {
        return Err(Fail::new("имена дорожек должны быть попарно различны"));
    }
    Ok(lanes)
}

/// Каталог дорожек готовится до правки очереди: помеченный `in_progress` пункт,
/// чей `item-<дорожка>.json` не записался, сведение не найдёт.
fn prepare_run_dir(path: &str) -> Res<()> {
    fs::create_dir_all(path).map_err(|error| Fail::new(format!("Не удалось подготовить каталог дорожек {path}: {}", node_io_message(&error, "mkdir", path))).file(path))
}

/// Проставить `status: in_progress`, общую метку `started_at` и владельца
/// выбранным пунктам. Без владельца `claimed_by` снимается: иначе пункт,
/// отобранный у мёртвого прогона, хранил бы мёртвого владельца.
fn apply_pick(text: &str, chosen: &[Entry], now: &str, owner: Option<&str>) -> Res<String> {
    let mut result = text.to_string();
    for entry in chosen {
        result = match owner {
            None => without_fields(&with_fields(&result, &entry.slug, &[("status", "in_progress"), ("started_at", now)])?, &entry.slug, &["claimed_by"])?,
            Some(owner) => with_fields(&result, &entry.slug, &[("status", "in_progress"), ("started_at", now), ("claimed_by", owner)])?,
        };
    }
    Ok(result)
}

/// Дорожки, которым в этом прогоне достался пункт очереди: файлы `item-<дорожка>.json`.
fn taken_lanes(run_dir: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(run_dir) else { return Vec::new() };
    entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter_map(|name| name.strip_prefix("item-")?.strip_suffix(".json").filter(|lane| !lane.is_empty()).map(str::to_string)).collect()
}

/// Слаг пункта, взятого дорожкой. Файл без слага — отказ, называющий файл.
fn read_lane_slug(run_dir: &str, lane: &str) -> Res<String> {
    let path = join(run_dir, &format!("item-{lane}.json"));
    let unreadable = |reason: String| Fail::new(format!("Не удалось прочитать файл пункта дорожки {lane}: {reason}")).file(&path);
    let text = read_text(&path).map_err(|error| unreadable(node_io_message(&error, "open", &path)))?;
    if trim(&text).is_empty() {
        return Err(unreadable("Unexpected end of JSON input".to_string()));
    }
    let raw: Value = serde_json::from_str(&text).map_err(|error| unreadable(error.to_string()))?;
    match raw.get("slug").and_then(Value::as_str) {
        Some(slug) if !slug.is_empty() => Ok(slug.to_string()),
        _ => Err(Fail::new(format!("Файл пункта дорожки {lane} не содержит слага")).file(&path)),
    }
}

/// Объявленный каталог, в чьём рабочем дереве лежит путь, — либо `None`, если
/// путь принадлежит корню (в том числе когда путь равен самому объявленному каталогу).
fn nested_repo_of(nested: &[String], root_relative: &str) -> Option<String> {
    let mut by_length: Vec<&String> = nested.iter().collect();
    by_length.sort_by_key(|dir| std::cmp::Reverse(utf16_len(dir)));
    for declared in by_length {
        if root_relative == declared {
            return None;
        }
        if root_relative.strip_prefix(declared.as_str()).is_some_and(|rest| rest.starts_with('/')) {
            return Some(declared.clone());
        }
    }
    None
}

fn git(dir: &str, args: &[&str]) -> Res<String> {
    let failed = |detail: String| internal(format!("Command failed: git -C {dir} {}\n{detail}", args.join(" ")));
    let output = Command::new("git").arg("-C").arg(dir).args(args).stdin(Stdio::null()).output().map_err(|error| failed(error.to_string()))?;
    if !output.status.success() {
        return Err(failed(String::from_utf8_lossy(&output.stderr).into_owned()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Закоммитить один путь адресно, не индекс целиком. `false`, если коммитить
/// нечего: правок у пути нет, путь не отслеживается либо лежит вне репозитория.
fn commit_path(dir: &str, rel_path: &str, message: &str) -> Res<bool> {
    let Ok(porcelain) = git(dir, &["status", "--porcelain", "--", rel_path]) else { return Ok(false) };
    let line = trim(&porcelain);
    if line.is_empty() || line.starts_with('?') {
        return Ok(false);
    }
    git(dir, &["add", "--", rel_path])?;
    git(dir, &["commit", "-m", message, "--", rel_path])?;
    Ok(true)
}

/// Исполнить команду: `Some(код)` — исполнена, `None` — вызов целиком ведёт Node.
pub fn run_with(args: &[String], cwd: &Path, burnex_home: &Path, io: &mut Io) -> Option<i32> {
    // Node собирает конфигурацию и плагины до любой команды: отказ конфигурации
    // он печатает сам, а чужой плагин вправе вмешаться в состав команд.
    let resolved = config(cwd, burnex_home, &io.user_home).ok().filter(|resolved| !has_foreign_plugins(resolved, cwd))?;
    let cwd = cwd.to_string_lossy().into_owned();
    let outcome = parse_args(args).and_then(|args| {
        let file = resolve(&cwd, args.text("file").unwrap_or("backlog.md"));
        let action = args.positional.first().cloned().unwrap_or_default();
        let mut call = Call { args, file, cwd: cwd.clone(), burnex_home, config: &resolved, io: &mut *io };
        match action.as_str() {
            "list" => call.list(),
            "pick" => call.pick(),
            "finish" => call.finish(),
            "settle" => call.settle(),
            "add" => call.add(),
            "show" => call.show(),
            _ => Err(Fail::new(format!("неизвестное действие «{action}» у команды backlog, ожидалось одно из {}", ACTIONS.join(", ")))),
        }
    });
    match outcome {
        Ok(code) => Some(code),
        Err(error) if error.kind == Kind::Defer => None,
        Err(error) => {
            for line in error.report() {
                let _ = writeln!(io.err, "{line}");
            }
            Some(2)
        }
    }
}
