//! Команда `plugins`: осмотр дерева плагинов. Состав поставки постоянен и выгружен из неё
//! (`schemas/plugins.json`, `npm run vectors:rust`); чужие плагины осматривает движок.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use burnex_base::cli::parse;
use burnex_base::parse_json;
use burnex_base::units::format_columns;
use burnex_document::config::resolve::{Resolved, cabinet_dir, has_foreign_plugins, read_config_file};
use burnex_document::packages::build_package_index;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::daemon::Files;

const DAEMON_TIMEOUT: Duration = Duration::from_secs(1);

type Contributions = IndexMap<String, Vec<String>>;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Layer {
    Builtin,
    File { path: String },
    Directory { dir: String, layer: Origin, package: Option<String> },
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Origin {
    Project,
    Home,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum State {
    Active,
    Disabled,
    NotAttempted,
    Failed { reason: String },
}

#[derive(Deserialize)]
struct Declared {
    name: String,
    slot: bool,
}

#[derive(Deserialize)]
struct Requested {
    name: String,
    resolved: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    place: serde_json::Number,
    id: String,
    r#use: String,
    layer: Layer,
    state: State,
    declared_services: Vec<Declared>,
    requested_services: Vec<Requested>,
    contributions: Contributions,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Outside {
    owner: String,
    contributions: Contributions,
    declared_services: Vec<Declared>,
}

#[derive(Deserialize)]
struct Attribution {
    available: bool,
    reason: Option<String>,
}

/// Осмотр одного дерева — своего либо демона.
#[derive(Deserialize)]
struct Introspection {
    version: f64,
    rows: Vec<Row>,
    builtin: Outside,
    attribution: Attribution,
}

fn details(declared: &[Declared], requested: &[Requested], contributions: &Contributions) -> Vec<String> {
    let listed = |title: &str, items: Vec<String>, separator: &str| (!items.is_empty()).then(|| format!("    {title}: {}", items.join(separator)));
    let parts = contributions.iter().filter(|(_, names)| !names.is_empty()).map(|(service, names)| format!("{service}: {}", names.join(", "))).collect();
    [
        listed("сервисы объявлены", declared.iter().map(|service| if service.slot { format!("{} (слот)", service.name) } else { service.name.clone() }).collect(), ", "),
        listed("сервисы запрошены", requested.iter().map(|service| format!("{} ({})", service.name, if service.resolved { "разрешён" } else { "не разрешён" })).collect(), ", "),
        listed("вклады", parts, "; "),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl Introspection {
    fn lines(&self) -> Vec<String> {
        let columns: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|row| {
                let layer = match &row.layer {
                    Layer::Builtin => "встроенный".to_string(),
                    Layer::File { path } => path.clone(),
                    Layer::Directory { dir, layer, package } => {
                        let origin = match layer {
                            Origin::Project => "project",
                            Origin::Home => "home",
                        };
                        package.as_ref().map_or_else(|| format!("{dir} ({origin})"), |package| format!("{dir} (package {package} ({origin}))"))
                    }
                };
                let state = match &row.state {
                    State::Active => "действует".to_string(),
                    State::Disabled => "отключена".to_string(),
                    State::NotAttempted => "не загружалась".to_string(),
                    State::Failed { reason } => format!("отказ: {reason}"),
                };
                vec![row.place.to_string(), row.id.clone(), layer, row.r#use.clone(), state]
            })
            .collect();
        let mut lines = Vec::new();
        for (row, line) in self.rows.iter().zip(format_columns(&columns)) {
            lines.push(line);
            lines.extend(details(&row.declared_services, &row.requested_services, &row.contributions));
        }
        let outside = details(&self.builtin.declared_services, &[], &self.builtin.contributions);
        if !outside.is_empty() {
            lines.push(format!("{} (вне строк дерева):", self.builtin.owner));
            lines.extend(outside);
        }
        if !self.attribution.available {
            lines.push(format!("вклады и сервисы строкам не приписаны: {}", self.attribution.reason.as_deref().unwrap_or_default()));
        }
        lines
    }
}

/// Есть ли каталоги плагинов, в том числе с одной браузерной половиной: их строки знает только движок.
fn has_plugin_dirs(resolved: &Resolved, cwd: &Path) -> bool {
    let index = build_package_index(Some(&cwd.to_string_lossy()), &resolved.global_path.to_string_lossy());
    let packages = index.packages.iter().filter(|package| package.is_active()).map(|package| PathBuf::from(&package.dir));
    let homes = [resolved.global_path.parent().unwrap_or(Path::new("")).to_path_buf(), cabinet_dir(cwd)];
    homes.into_iter().chain(packages).any(|dir| std::fs::read_dir(dir.join("plugins")).is_ok_and(|entries| entries.flatten().any(|entry| entry.path().is_dir())))
}

/// Дерево этого вызова: строки поставки и модули ключа `plugins` с файлом, который их назвал первым.
fn own(resolved: &Resolved) -> Result<Value> {
    let mut tree: Value = serde_json::from_str(include_str!("../schemas/plugins.json"))?;
    let rows = tree["rows"].as_array_mut().map(std::mem::take).unwrap_or_default();
    let (mut rows, shipped): (Vec<Value>, Vec<Value>) = rows.into_iter().partition(|row| row["layer"]["kind"] == "builtin");
    for path in [Some(&resolved.global_path), resolved.project_path.as_ref()].into_iter().flatten() {
        let config = read_config_file(path)?.unwrap_or_default();
        for id in config["plugins"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let module = id.replacen("stepcast/", "burnex/", usize::from(id.starts_with("stepcast/")));
            let Some(row) = shipped.iter().find(|row| row["use"] == module.as_str()) else { continue };
            if rows.iter().any(|known| known["id"] == id) {
                continue;
            }
            let mut row = row.clone();
            row["place"] = json!(rows.len() + 1);
            row["id"] = json!(id);
            row["layer"]["path"] = json!(path);
            rows.push(row);
        }
    }
    tree["rows"] = json!(rows);
    Ok(tree)
}

/// Ответ `GET /api/plugins` демона: код и тело. HTTP/1.0 просит ответ без нарезки на куски.
fn ask(port: u16) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), DAEMON_TIMEOUT)?;
    stream.set_read_timeout(Some(DAEMON_TIMEOUT))?;
    stream.set_write_timeout(Some(DAEMON_TIMEOUT))?;
    // Одной записью: `write!` разбил бы запрос на несколько, и сервер ответил бы на его начало.
    stream.write_all(format!("GET /api/plugins HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply)?;
    let reply = String::from_utf8_lossy(&reply);
    let (head, body) = reply.split_once("\r\n\r\n").ok_or(std::io::ErrorKind::InvalidData)?;
    let status = head.split(' ').nth(1).and_then(|code| code.parse().ok()).ok_or(std::io::ErrorKind::InvalidData)?;
    Ok((status, body.to_string()))
}

/// Осмотр живого демона: порт, ответ как есть и он же разобранный. `Err` — почему его нет.
fn of_daemon(burnex_home: &Path) -> Result<(u16, Value, Introspection), String> {
    let port = Files::of(burnex_home).running().ok_or("демон витрины не запущен")?.port;
    let (status, body) = ask(port).map_err(|_| "демон не отвечает: fetch failed")?;
    if !(200..300).contains(&status) {
        return Err(format!("демон ответил кодом {status}"));
    }
    let body: Value = parse_json(&body).map_err(|error| format!("демон не отвечает: {error}"))?;
    let tree = Introspection::deserialize(&body).ok().filter(|tree| tree.version == 2.0).ok_or("ответ демона не разобрался как осмотр")?;
    Ok((port, body, tree))
}

/// `None` — в составе есть чужой плагин: дерево собирает движок.
pub fn run(burnex_home: &Path, args: &[String], cwd: &Path) -> Result<Option<i32>> {
    // Отказ конфигурации звучит раньше отказа разбора.
    let resolved = crate::checks::resolve_at(cwd, burnex_home, Vec::new())?;
    if has_foreign_plugins(&resolved, cwd) || has_plugin_dirs(&resolved, cwd) {
        return Ok(None);
    }
    let args = parse("plugins", args)?;
    let own = own(&resolved)?;
    let daemon = of_daemon(burnex_home);
    if args.on("json") {
        let daemon = match daemon {
            Ok((port, tree, _)) => json!({ "available": true, "port": port, "introspection": tree }),
            Err(reason) => json!({ "available": false, "reason": reason }),
        };
        println!("{}", serde_json::to_string_pretty(&json!({ "own": own, "daemon": daemon }))?);
        return Ok(Some(0));
    }
    Introspection::deserialize(&own)?.lines().iter().for_each(|line| println!("{line}"));
    match daemon {
        Ok((port, _, tree)) => {
            println!("\nвитрина (демон на порту {port}, дерево разрешено домашним слоем без проекта):");
            tree.lines().iter().for_each(|line| println!("{line}"));
        }
        Err(reason) => println!("\nвитрина: {reason}"),
    }
    Ok(Some(0))
}
