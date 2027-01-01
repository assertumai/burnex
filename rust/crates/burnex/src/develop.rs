//! Команды разработки пакета: новый пакет из шаблона, сборка, запуск на заготовленных ответах.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use burnex_kernel::{HttpResponse, Kernel, MockTransport, PartKind};
use burnex_sandbox::Sandbox;
use serde_json::{Value, json};

/// SDK поставляется внутри исполняемого файла: пакет собирается на машине, где есть только Burnex и Rust.
const SDK: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../../../sdk/Cargo.toml")),
    ("src/lib.rs", include_str!("../../../sdk/src/lib.rs")),
    ("wit/kernel.wit", include_str!("../../../sdk/wit/kernel.wit")),
];

const TEMPLATE: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../../../template/Cargo.toml")),
    ("package.yml", include_str!("../../../template/package.yml")),
    ("src/lib.rs", include_str!("../../../template/src/lib.rs")),
    ("AGENTS.md", include_str!("../../../template/AGENTS.md")),
    (".gitignore", include_str!("../../../template/gitignore")),
];

fn write_files(root: &Path, files: &[(&str, &str)], fill: impl Fn(&str) -> String) -> Result<()> {
    for (name, text) in files {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().expect("папка файла"))?;
        std::fs::write(&file, fill(text)).with_context(|| format!("не записан {}", file.display()))?;
    }
    Ok(())
}

/// Новый пакет из шаблона в папке `<куда>/<имя>`.
pub fn new(kernel: &Kernel, name: &str, parent: &Path) -> Result<i32> {
    ensure!(burnex_manifest::is_slug(name), "имя пакета «{name}»: нужны строчные латинские буквы, цифры и дефисы");
    let dir = parent.join(name);
    ensure!(!dir.exists(), "папка {} уже есть", dir.display());
    let sdk = kernel.paths.home.join("kernel").join("sdk");
    write_files(&sdk, SDK, str::to_string)?;

    let type_name: String = name.split('-').map(|part| part[..1].to_uppercase() + &part[1..]).collect();
    let type_name = if type_name.starts_with(|first: char| first.is_ascii_digit()) { format!("P{type_name}") } else { type_name };
    let fill = |text: &str| text.replace("{{name}}", name).replace("{{crate}}", &name.replace('-', "_")).replace("{{type}}", &type_name).replace("{{sdk}}", &sdk.to_string_lossy());
    write_files(&dir, TEMPLATE, fill)?;
    kernel.add(&dir)?;
    println!("Пакет «{name}» создан в {}", dir.display());
    println!("Собрать:  burnex package build {name}");
    println!("Включить: burnex package enable {name}");
    println!("Запуск:   burnex package {name} hello '{{\"name\":\"мир\"}}'");
    Ok(0)
}

fn cargo() -> Command {
    let on_path = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("cargo").is_file()));
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo/bin/cargo"));
    match home {
        Some(file) if !on_path && file.is_file() => Command::new(file),
        _ => Command::new("cargo"),
    }
}

/// Собрать компонент пакета. Аргумент — имя пакета или папка.
pub fn build(kernel: &Kernel, target: &str) -> Result<i32> {
    let dir = if Path::new(target).join("package.yml").is_file() {
        PathBuf::from(target)
    } else {
        let snapshot = kernel.snapshot()?;
        let Some(entry) = snapshot.entries.get(target) else { bail!("нет пакета «{target}». Список: burnex package list") };
        entry.package.dir.clone().with_context(|| format!("у встроенного пакета «{target}» нет исходников"))?
    };
    // `build.rs` исполняется вне песочницы, а согласия на сборку у чужого пакета никто не спрашивал.
    let source = dir.canonicalize()?;
    let foreign = kernel.snapshot()?.entries.into_values().find(|entry| entry.package.is_installed() && entry.package.dir.as_ref().and_then(|dir| dir.canonicalize().ok()).is_some_and(|dir| source.starts_with(dir)));
    if let Some(entry) = foreign {
        bail!("пакет «{}» поставлен готовым из внешнего источника: сборка исполнила бы его код вне песочницы. Собирайте свою копию исходников", entry.package.name());
    }
    ensure!(dir.join("Cargo.toml").is_file(), "в папке {} нет Cargo.toml: собирать нечего", dir.display());
    let status = cargo().args(["build", "--release", "--target", "wasm32-wasip2"]).current_dir(&dir).status().context("cargo не запущен: установите Rust через https://rustup.rs")?;
    if !status.success() {
        return Ok(status.code().unwrap_or(1));
    }
    println!("Пакет собран. Работающий демон подхватит новую версию сам.");
    Ok(0)
}

/// Запустить команду пакета на заготовленных ответах вместо сети и напечатать отчёт.
pub fn mock(kernel: Kernel, package: &str, command: &str, input: &str, answers: &Path) -> Result<i32> {
    let text = std::fs::read_to_string(answers).with_context(|| format!("не прочитан {}", answers.display()))?;
    let answers: Vec<Value> = serde_json::from_str(&text).context("файл ответов — массив JSON")?;
    let prepared = answers.iter().map(|answer| {
        let body = match &answer["body"] {
            Value::String(text) => text.clone().into_bytes(),
            other => other.to_string().into_bytes(),
        };
        let headers = answer["headers"].as_object().map(|map| map.iter().map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default();
        HttpResponse { status: answer["status"].as_u64().unwrap_or(200) as u16, headers, body }
    });
    let transport = Arc::new(MockTransport::new(prepared));
    let kernel = Arc::new(kernel.with_transport(transport.clone()));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let outcome = runtime.block_on(async { Sandbox::new(kernel)?.run(package, PartKind::Command, command, input).await });
    let requests: Vec<Value> = transport
        .requests()
        .into_iter()
        .map(|request| {
            let body = request.body.and_then(|body| serde_json::from_slice::<Value>(&body).ok().or_else(|| String::from_utf8(body).ok().map(Value::String)));
            json!({ "method": request.method, "url": request.url, "body": body })
        })
        .collect();
    let report = match &outcome {
        Ok(output) => json!({ "ok": true, "output": output, "requests": requests }),
        Err(error) => json!({ "ok": false, "error": format!("{error:#}"), "requests": requests }),
    };
    println!("{report}");
    Ok(i32::from(outcome.is_err()))
}
