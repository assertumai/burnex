//! Состояние установки для экрана «System» (`src/parts/ui/system.ts`,
//! `screens/system/server.ts`, `daemon/launchd.ts`, `src/parts/install/`).
//!
//! Только чтение: версия и способ установки, сведения о демоне, состояние
//! автозапуска и хвост журнала действия. Бэкенды, отказы и модели без цены
//! дополняет сервер (`burnex-server/src/system.rs`): ему известны исходы проб,
//! он же исполняет действия.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use burnex_document::config::resolve::home_root;
use burnex_document::paths::{basename, join, relative};
use serde_json::{Map, Value, json};

use crate::exit_log::iso_from_ms;
use crate::Reply;

pub const AGENT_LABEL: &str = "ai.burnex.daemon";
/// Точки входа агента, не зависящие от релиза: программа на Rust и прежний вход Node.
const STABLE_ENTRIES: [&str; 2] = ["/current/bin/burnex", "/current/dist/src/bin.js"];
/// Последних строк журнала действия в ответе `GET /api/system/log`.
const LOG_TAIL_LINES: usize = 200;

/// Сведения демона о самом себе.
#[derive(Debug, Clone)]
pub struct DaemonSelf {
    pub pid: u32,
    /// Момент старта сервера, мс с эпохи.
    pub started_at_ms: i64,
    pub port: u16,
    pub project_root: Option<String>,
    /// Точка входа процесса демона.
    pub entry: String,
}

/// Что сообщает launchd об агенте автозапуска.
#[derive(Debug, Clone)]
pub struct Launchd {
    /// Платформа словом Node (`darwin`, `linux`, …).
    pub platform: String,
    /// Дом, в котором лежит `Library/LaunchAgents`.
    pub home: String,
    /// Вывод `launchctl print gui/<uid>/ai.burnex.daemon`; `None` — команда отказала, агент не загружен.
    pub printed: Option<String>,
}

/// Откуда берётся состояние установки: всё внедряется, чтобы проверка не трогала машину.
pub struct SystemHost<'a> {
    pub now_ms: i64,
    /// Корень поставки движка.
    pub engine_root: String,
    /// Каталог Burnex пользователя: в нём `install.json` и `releases/`.
    pub burnex_home: String,
    /// Лежит ли каталог в рабочем дереве git.
    pub is_git_tree: &'a dyn Fn(&str) -> bool,
    pub launchd: Launchd,
}

/// Платформа словом Node.
pub fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// Каталог Burnex пользователя: `BURNEX_HOME` (прежнее имя — `STEPCAST_HOME`), иначе `~/.burnex`.
pub fn burnex_home(env_home: Option<&str>, home: &Path) -> String {
    match env_home.filter(|value| !value.is_empty()) {
        Some(value) => value.to_string(),
        None => home_root(home).to_string_lossy().into_owned(),
    }
}

/// Проба git: каталог внутри рабочего дерева (`git rev-parse --is-inside-work-tree`).
pub fn is_git_tree(dir: &str) -> bool {
    Command::new("git").args(["rev-parse", "--is-inside-work-tree"]).current_dir(dir).output().is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true")
}

/// Проба launchd этой машины: только чтение (`launchctl print`).
pub fn probe_launchd(home: &Path) -> Launchd {
    let platform = node_platform().to_string();
    let printed = (platform == "darwin")
        .then(|| {
            let uid = Command::new("id").arg("-u").output().ok().map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())?;
            let out = Command::new("launchctl").args(["print", &format!("gui/{uid}/{AGENT_LABEL}")]).output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        })
        .flatten();
    Launchd { platform, home: home.to_string_lossy().into_owned(), printed }
}

fn xml_unescape(value: &str) -> String {
    value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Точка входа из `ProgramArguments` файла агента: программа, а в файле прежнего демона — модуль вслед за Node.
fn plist_entry(text: &str) -> Option<String> {
    let after_key = &text[text.find("<key>ProgramArguments</key>")? + "<key>ProgramArguments</key>".len()..];
    let array = after_key.trim_start().strip_prefix("<array>")?;
    let array = &array[..array.find("</array>")?];
    let mut rest = array;
    let mut found = Vec::new();
    while let Some(start) = rest.find("<string>") {
        let tail = &rest[start + "<string>".len()..];
        let end = tail.find("</string>")?;
        found.push(&tail[..end]);
        rest = &tail[end + "</string>".len()..];
    }
    found.get(usize::from(found.get(1).is_some_and(|second| *second != "up"))).map(|entry| xml_unescape(entry))
}

/// Строка `pid = <число>` вывода `launchctl print` (первая, занимающая строку целиком).
fn printed_pid(printed: &str) -> Option<u64> {
    printed.lines().find_map(|line| line.trim().strip_prefix("pid = ").filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).and_then(|digits| digits.parse().ok()))
}

/// Состояние агента автозапуска (`agentState`).
pub fn agent_state(launchd: &Launchd) -> Value {
    if launchd.platform != "darwin" {
        return json!({ "supported": false, "reason": format!("автозапуск работает только на macOS: launchd нет на этой системе ({})", launchd.platform) });
    }
    let plist_path = join(&[&launchd.home, "Library", "LaunchAgents", &format!("{AGENT_LABEL}.plist")]);
    let plist = Path::new(&plist_path).exists();
    let mut state = Map::new();
    state.insert("supported".to_string(), json!(true));
    state.insert("plist".to_string(), json!(plist));
    state.insert("loaded".to_string(), json!(launchd.printed.is_some()));
    if let Some(pid) = launchd.printed.as_deref().and_then(printed_pid) {
        state.insert("pid".to_string(), json!(pid));
    }
    if let Some(entry) = fs::read_to_string(&plist_path).ok().and_then(|text| plist_entry(&text)) {
        let stable = STABLE_ENTRIES.iter().any(|known| entry.contains(known));
        state.insert("entry".to_string(), json!(entry));
        state.insert("entryStable".to_string(), json!(stable));
    }
    Value::Object(state)
}

/// Паспорт установки `install.json` из дома Burnex. `Ok(None)` — файла нет, `Err` — причина словами движка.
pub fn install_manifest(burnex_home: &Path) -> Result<Option<Value>, String> {
    let Ok(text) = fs::read_to_string(burnex_home.join("install.json")) else { return Ok(None) };
    let raw: Value = serde_json::from_str(&text).map_err(|_| "Паспорт установки не разбирается как JSON".to_string())?;
    let method = raw.as_object().and_then(|fields| fields.get("method"));
    let required: &[&str] = match method.and_then(Value::as_str) {
        Some("managed") => &["repo", "ref", "version", "releases_dir"],
        Some("checkout") => &["dir"],
        Some("npm") => &["package"],
        _ => {
            return Err(match method {
                None => "В паспорте установки нет поля method (managed|checkout|npm)".to_string(),
                Some(other) => format!("Неизвестный способ установки в паспорте: {other} (допустимы managed|checkout|npm)"),
            });
        }
    };
    let optional: &[&str] = if required.len() == 4 { &["bin_dir", "installed_at"] } else { &[] };
    let wrong = required.iter().find(|field| !raw[**field].is_string()).or_else(|| optional.iter().find(|field| raw.get(**field).is_some_and(|value| !value.is_string())));
    if let Some(field) = wrong {
        return Err(format!("В паспорте установки (method: {}) не задано или неверно поле {field}", method.and_then(Value::as_str).unwrap_or_default()));
    }
    Ok(Some(raw))
}

/// Программа, которой поднимают демон. Установка релизами даёт путь через `current`: тогда
/// переключение ссылки и есть обновление, а путь в конкретный релиз остался бы на старом коде.
pub fn daemon_entry(burnex_home: &Path, engine_root: Option<&Path>) -> std::io::Result<PathBuf> {
    let managed = || {
        let manifest = install_manifest(burnex_home).ok()?.filter(|manifest| manifest["method"] == "managed")?;
        let releases = PathBuf::from(manifest["releases_dir"].as_str()?);
        let inside = engine_root?.canonicalize().ok()?.starts_with(releases.canonicalize().ok()?);
        Some(releases.join("current/bin/burnex")).filter(|entry| inside && entry.exists())
    };
    managed().map_or_else(std::env::current_exe, Ok)
}

/// Способ установки: паспорт либо вывод по пути. `Err` — причина словами движка.
pub fn describe_install(host: &SystemHost) -> Result<(Value, &'static str), String> {
    if let Some(manifest) = install_manifest(Path::new(&host.burnex_home))? {
        return Ok((manifest, "manifest"));
    }

    let root = &host.engine_root;
    let no_manifest = || format!("Не удалось определить, как поставлен stepcast ({root}): паспорта установки нет. Поставьте движок через install.sh (curl -fsSL …/scripts/install.sh | bash) или заведите install.json вручную");
    if root.split('/').any(|segment| segment == "node_modules") {
        let name = fs::read_to_string(join(&[root, "package.json"])).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|package| package["name"].as_str().map(str::to_string));
        return Ok((json!({ "method": "npm", "package": name.unwrap_or_else(|| "burnex".to_string()) }), "inferred"));
    }
    let rel = relative(&join(&[&host.burnex_home, "releases"]), root);
    let inside_releases = !rel.is_empty() && rel != ".." && !rel.starts_with("../") && !rel.starts_with('/');
    if !inside_releases && (host.is_git_tree)(root) {
        return Ok((json!({ "method": "checkout", "dir": root }), "inferred"));
    }
    Err(no_manifest())
}

fn engine_view(host: &SystemHost) -> Value {
    let mut view = Map::new();
    let version = fs::read_to_string(join(&[&host.engine_root, "package.json"])).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|package| package["version"].as_str().map(str::to_string));
    if let Some(version) = version {
        view.insert("version".to_string(), json!(version));
    }
    view.insert("root".to_string(), json!(host.engine_root));
    match describe_install(host) {
        Err(error) => drop(view.insert("error".to_string(), json!(error))),
        Ok((manifest, source)) => {
            view.insert("method".to_string(), manifest["method"].clone());
            view.insert("source".to_string(), json!(source));
            match manifest["method"].as_str() {
                Some("managed") => {
                    let mut managed = Map::new();
                    managed.insert("ref".to_string(), manifest["ref"].clone());
                    managed.insert("version".to_string(), manifest["version"].clone());
                    if let Some(installed_at) = manifest.get("installed_at") {
                        managed.insert("installedAt".to_string(), installed_at.clone());
                    }
                    let current = join(&[manifest["releases_dir"].as_str().unwrap_or_default(), "current"]);
                    if let Ok(target) = fs::read_link(&current) {
                        managed.insert("release".to_string(), json!(basename(target.to_string_lossy().trim_end_matches('/'))));
                    }
                    view.insert("managed".to_string(), Value::Object(managed));
                }
                Some("checkout") => drop(view.insert("checkoutDir".to_string(), manifest["dir"].clone())),
                _ => drop(view.insert("npmPackage".to_string(), manifest["package"].clone())),
            }
        }
    }
    Value::Object(view)
}

/// Начало ответа `GET /api/system`: `generatedAt`, `engine`, `daemon`,
/// `autostart`. Остальные поля ответа (`backends`, `backendsError`,
/// `unattributedRefusals`, `unpriced`) дополняет сервер.
pub fn system_view(daemon: &DaemonSelf, host: &SystemHost) -> Value {
    let mut autostart = agent_state(&host.launchd);
    let supported = autostart["supported"] == json!(true);
    let this_daemon = supported && autostart["loaded"] == json!(true) && autostart["pid"].as_u64() == Some(u64::from(daemon.pid));
    if supported {
        autostart["thisDaemon"] = json!(this_daemon);
    }
    let mut about = Map::new();
    about.insert("pid".to_string(), json!(daemon.pid));
    about.insert("startedAt".to_string(), json!(iso_from_ms(daemon.started_at_ms)));
    about.insert("port".to_string(), json!(daemon.port));
    if let Some(project_root) = &daemon.project_root {
        about.insert("projectRoot".to_string(), json!(project_root));
    }
    about.insert("entry".to_string(), json!(daemon.entry));
    about.insert("underLaunchd".to_string(), json!(this_daemon));
    json!({ "generatedAt": iso_from_ms(host.now_ms), "engine": engine_view(host), "daemon": about, "autostart": autostart })
}

/// `GET /api/system/log?kind=update|autostart`: хвост журнала действия.
/// `log_dir` — каталог Burnex в доме (`homeRoot`), `run` — исход последнего
/// действия этого вида из памяти демона.
pub fn system_log_get(log_dir: &str, kind: Option<&str>, run: Option<&Value>) -> Reply {
    let Some(kind) = kind.filter(|kind| matches!(*kind, "update" | "autostart")) else { return Err((400, "kind must be \"update\" or \"autostart\"".to_string())) };
    let path = join(&[log_dir, &format!("{kind}.log")]);
    let mut lines: Vec<String> = match fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).split('\n').map(str::to_string).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err((500, error.to_string())),
    };
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let tail = lines.split_off(lines.len().saturating_sub(LOG_TAIL_LINES));
    let mut body = json!({ "kind": kind, "path": path, "lines": tail });
    if let Some(run) = run {
        body["run"] = run.clone();
    }
    Ok(body)
}

