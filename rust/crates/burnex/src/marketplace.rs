//! Встроенный пакет «маркетплейс»: установка пакетов из папки, git, архива и
//! каталога. Отключаемый, как любой пакет: без него пакеты ставятся только
//! командой ядра `package add` из папки на этой машине.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use burnex_kernel::{Builtin, Grant, Kernel, Status};
use burnex_manifest::{MARKETPLACE, PackageManifest, shipped_package};
use burnex_marketplace::Source;
use burnex_sandbox::Sandbox;

const HELP: &str = "\
burnex install <источник> [флаги]

Источник:
  папка с package.yml
  архив .tar.gz — файл или адрес https (для адреса обязателен --sha256)
  репозиторий git — адрес или папка .git
  имя пакета — вместе с --catalog

--catalog <файл|адрес>  Каталог пакетов: имя, архив и его SHA-256
--sha256 <хеш>          Ожидаемый SHA-256 архива
--ref <ветка|тег>       Ветка или тег git
--path <папка>          Папка пакета внутри источника
--yes                   Согласиться на права пакета без вопроса
--allow-native          Доверять коду пакета вне песочницы: шагам, скриптам, плагинам, виджетам

Установка код пакета не запускает. Пакет с кодом включается после согласия на его права.
";

pub struct Marketplace;

impl Builtin for Marketplace {
    fn manifest(&self) -> PackageManifest {
        shipped_package(MARKETPLACE)
    }

    fn run(&self, kernel: &Arc<Kernel>, command: &str, args: &[String]) -> Result<i32> {
        match command {
            "install" => install(kernel, args),
            other => bail!("у пакета marketplace нет команды {other}"),
        }
    }
}

fn install(kernel: &Arc<Kernel>, args: &[String]) -> Result<i32> {
    let (mut source, mut catalog, mut grant) = (Source::default(), None, Grant::default());
    let mut rest = args.iter().map(String::as_str);
    while let Some(word) = rest.next() {
        let mut value = |flag: &str| rest.next().map(str::to_string).with_context(|| format!("после {flag} нужно значение"));
        match word {
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(0);
            }
            "--yes" => grant.permissions = true,
            "--allow-native" => grant.native = true,
            "--catalog" => catalog = Some(value(word)?),
            "--sha256" => source.sha256 = Some(value(word)?),
            "--ref" => source.reference = Some(value(word)?),
            "--path" => source.subdir = Some(value(word)?),
            flag if flag.starts_with('-') => bail!("неизвестный флаг {flag}. Справка: burnex install --help"),
            location if source.location.is_empty() => source.location = location.to_string(),
            extra => bail!("лишний аргумент {extra}. Справка: burnex install --help"),
        }
    }
    if source.location.is_empty() {
        bail!("не задан источник. Справка: burnex install --help");
    }

    let work = tempfile::tempdir().context("нет временной папки")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let (source, staged) = runtime.block_on(async {
        let source = match &catalog {
            Some(catalog) => burnex_marketplace::from_catalog(catalog, &source.location).await?,
            None => source,
        };
        let staged = burnex_marketplace::fetch(&source, work.path()).await?;
        Ok::<_, anyhow::Error>((source, staged))
    })?;
    let was_disabled = |name: &str| kernel.snapshot().ok().and_then(|snapshot| snapshot.entries.get(name).map(|entry| entry.status == Status::Disabled));
    let before = PackageManifest::parse_text(&std::fs::read_to_string(staged.join("package.yml"))?).ok().and_then(|manifest| was_disabled(&manifest.name));
    let done = Sandbox::new(kernel.clone())?.install(&staged, &source.origin())?;
    match &done.previous {
        Some(previous) => println!("Пакет «{}» обновлён: {previous} → {}", done.name, done.version),
        None => println!("Пакет «{}» {} установлен", done.name, done.version),
    }
    if done.source_changed {
        println!("Источник пакета другой: согласие и подключения прежнего сняты.");
    }
    // Пакет, который пользователь отключил сам, обновление не включает.
    if before == Some(true) {
        println!("Пакет отключён. Включить: burnex package enable {}", done.name);
        return Ok(0);
    }
    crate::enable(kernel, &done.name, grant)
}
