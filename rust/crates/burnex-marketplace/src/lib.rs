//! Откуда берутся пакеты: папка, git, архив и каталог. Результат — папка с
//! `package.yml`, которую ставит ядро. Код пакета здесь не запускается.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use burnex_manifest::PackageManifest;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Предел размера архива и распакованного пакета.
const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Источник пакета.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    /// Папка, архив `.tar.gz` (файл или адрес https) или репозиторий git.
    pub location: String,
    /// Ветка или тег git.
    pub reference: Option<String>,
    /// Папка пакета внутри источника.
    pub subdir: Option<String>,
    /// Ожидаемый SHA-256 архива. Для архива из сети обязателен.
    pub sha256: Option<String>,
    /// Что обещал каталог.
    pub listed: Option<Listed>,
}

/// Запись каталога, по которой найден источник: пакет обязан быть тем, что она называет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    catalog: String,
    name: String,
    version: String,
}

/// Путь на этой машине — полный, адрес — как задан.
fn place(location: &str) -> String {
    fs::canonicalize(location).map_or_else(|_| location.to_string(), |path| path.to_string_lossy().into_owned())
}

impl Source {
    /// Откуда пакет: по этой строке ядро отличает обновление от одноимённого чужого пакета.
    /// Ветка, тег и архив новой версии в каталоге источник не меняют.
    pub fn origin(&self) -> String {
        match &self.listed {
            Some(listed) => format!("каталог {}#{}", place(&listed.catalog), listed.name),
            None => format!("{}#{}", place(&self.location), self.subdir.as_deref().unwrap_or_default()),
        }
    }
}

/// Каталог пакетов: имя → архив с хешем.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u32,
    packages: BTreeMap<String, CatalogEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogEntry {
    version: String,
    /// Адрес https или путь относительно каталога.
    archive: String,
    sha256: String,
}

fn is_archive(location: &str) -> bool {
    location.ends_with(".tar.gz") || location.ends_with(".tgz")
}

fn is_remote(location: &str) -> bool {
    location.contains("://") || location.starts_with("git@")
}

async fn download(url: &str) -> Result<Vec<u8>> {
    ensure!(url.starts_with("https://"), "из сети пакет берётся только по https: {url}");
    let mut response = reqwest::get(url).await.with_context(|| format!("не скачан {url}"))?.error_for_status().with_context(|| format!("не скачан {url}"))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        bytes.extend_from_slice(&chunk);
        ensure!(bytes.len() as u64 <= MAX_BYTES, "{url} больше {} МБ", MAX_BYTES / 1024 / 1024);
    }
    Ok(bytes)
}

async fn read_location(location: &str) -> Result<Vec<u8>> {
    if is_remote(location) {
        return download(location).await;
    }
    fs::read(location).with_context(|| format!("не прочитан {location}"))
}

/// Найти пакет в каталоге. Каталог — файл JSON или адрес https.
pub async fn from_catalog(catalog: &str, name: &str) -> Result<Source> {
    let text = read_location(catalog).await?;
    let parsed: Catalog = serde_json::from_slice(&text).with_context(|| format!("каталог {catalog} не разобран"))?;
    ensure!(parsed.version == 1, "каталог {catalog}: версия {} не поддерживается", parsed.version);
    let Some(entry) = parsed.packages.get(name) else {
        let known: Vec<&str> = parsed.packages.keys().map(String::as_str).collect();
        bail!("в каталоге нет пакета «{name}». Есть: {}", known.join(", "));
    };
    let location = if is_remote(&entry.archive) || Path::new(&entry.archive).is_absolute() {
        entry.archive.clone()
    } else {
        // Путь относительно каталога: рядом с файлом или с адресом.
        let (base, _) = catalog.rsplit_once('/').unwrap_or((".", ""));
        format!("{base}/{}", entry.archive)
    };
    Ok(Source { location, sha256: Some(entry.sha256.clone()), listed: Some(Listed { catalog: catalog.to_string(), name: name.to_string(), version: entry.version.clone() }), ..Source::default() })
}

fn unpack(bytes: &[u8], to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes).take(MAX_BYTES + 1));
    let mut total = 0u64;
    for entry in archive.entries().context("архив не читается")? {
        let mut entry = entry.context("архив не читается")?;
        let kind = entry.header().entry_type();
        // Ссылки и устройства в пакете не нужны и опасны: только файлы и папки.
        ensure!(kind.is_file() || kind.is_dir(), "в архиве есть запись, которая не файл и не папка: {}", entry.path()?.display());
        total += entry.size();
        ensure!(total <= MAX_BYTES, "пакет в распакованном виде больше {} МБ", MAX_BYTES / 1024 / 1024);
        ensure!(entry.unpack_in(to)?, "запись архива выходит за пределы пакета: {}", entry.path()?.display());
    }
    Ok(())
}

fn clone(source: &Source, to: &Path) -> Result<()> {
    ensure!(!source.location.starts_with('-'), "адрес репозитория не может начинаться с дефиса");
    let mut git = std::process::Command::new("git");
    git.args(["clone", "--quiet", "--depth", "1"]);
    if let Some(reference) = &source.reference {
        ensure!(!reference.starts_with('-'), "имя ветки не может начинаться с дефиса");
        git.args(["--branch", reference]);
    }
    let output = git.arg("--").arg(&source.location).arg(to).output().context("не запущен git")?;
    ensure!(output.status.success(), "git clone не прошёл: {}", String::from_utf8_lossy(&output.stderr).trim());
    Ok(())
}

/// Папка пакета внутри полученного: сама папка или единственная вложенная.
fn package_root(dir: &Path, subdir: Option<&str>) -> Result<PathBuf> {
    if let Some(subdir) = subdir {
        ensure!(!Path::new(subdir).is_absolute() && !subdir.split(['/', '\\']).any(|part| part == ".."), "папка пакета задаётся путём внутри источника");
        let inner = dir.join(subdir);
        ensure!(inner.join("package.yml").is_file(), "в папке {subdir} источника нет package.yml");
        return Ok(inner);
    }
    if dir.join("package.yml").is_file() {
        return Ok(dir.to_path_buf());
    }
    let inner: Vec<PathBuf> = fs::read_dir(dir)?.filter_map(|entry| entry.ok().map(|entry| entry.path())).filter(|path| path.join("package.yml").is_file()).collect();
    match inner.as_slice() {
        [only] => Ok(only.clone()),
        [] => bail!("в источнике нет package.yml"),
        _ => bail!("в источнике несколько пакетов: укажите папку нужного"),
    }
}

/// Получить пакет в рабочую папку. Возвращает папку с `package.yml`.
pub async fn fetch(source: &Source, work: &Path) -> Result<PathBuf> {
    let dir = obtain(source, work).await?;
    if let Some(Listed { catalog, name, version }) = &source.listed {
        let manifest = PackageManifest::parse_text(&fs::read_to_string(dir.join("package.yml"))?)?;
        let given = manifest.package_version.to_string();
        ensure!(manifest.name == *name && given == *version, "каталог {catalog} обещает «{name}» {version}, в архиве «{}» {given}. Пакет не поставлен", manifest.name);
    }
    Ok(dir)
}

async fn obtain(source: &Source, work: &Path) -> Result<PathBuf> {
    let location = source.location.as_str();
    if is_archive(location) {
        ensure!(source.sha256.is_some() || !is_remote(location), "архив из сети ставится только со сверкой: укажите его SHA-256");
        let bytes = read_location(location).await?;
        if let Some(expected) = &source.sha256 {
            let actual: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
            ensure!(actual.eq_ignore_ascii_case(expected.trim()), "хеш архива не совпал: ожидался {expected}, получен {actual}. Пакет не поставлен");
        }
        let to = work.join("unpacked");
        unpack(&bytes, &to)?;
        return package_root(&to, source.subdir.as_deref());
    }
    ensure!(source.sha256.is_none(), "SHA-256 сверяется только у архива .tar.gz");
    if !is_remote(location) && Path::new(location).is_dir() && !location.ends_with(".git") {
        return package_root(Path::new(location), source.subdir.as_deref());
    }
    ensure!(is_remote(location) || Path::new(location).exists(), "источника {location} нет: нужна папка, архив .tar.gz или репозиторий git");
    let to = work.join("repo");
    clone(source, &to)?;
    package_root(&to, source.subdir.as_deref())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use sha2::{Digest, Sha256};

    use super::{Source, fetch, from_catalog};

    fn package(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("package.yml"), "version: 2\nkind: package\nname: tool\ndescription: Пример\npackage_version: 0.1.0\n").unwrap();
    }

    fn archive(file: &Path, build: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<fs::File>>)) -> String {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(fs::File::create(file).unwrap(), flate2::Compression::default()));
        build(&mut builder);
        builder.into_inner().unwrap().finish().unwrap();
        Sha256::digest(fs::read(file).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[tokio::test]
    async fn folder_archive_git_and_catalog_give_a_package_folder() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        package(&root.join("src/tool"));

        // Папка: как есть, или по имени вложенной.
        let folder = Source { location: root.join("src/tool").to_string_lossy().into(), ..Source::default() };
        assert!(fetch(&folder, &root.join("w1")).await.unwrap().join("package.yml").is_file());
        let nested = Source { location: root.join("src").to_string_lossy().into(), subdir: Some("tool".into()), ..Source::default() };
        assert!(fetch(&nested, &root.join("w1")).await.unwrap().ends_with("src/tool"));

        // Архив: хеш сверяется, чужой хеш останавливает установку.
        let file = root.join("tool.tar.gz");
        let sha = archive(&file, |builder| builder.append_dir_all("tool", root.join("src/tool")).unwrap());
        let packed = Source { location: file.to_string_lossy().into(), sha256: Some(sha.to_uppercase()), ..Source::default() };
        assert!(fetch(&packed, &root.join("w2")).await.unwrap().ends_with("unpacked/tool"));
        let forged = Source { sha256: Some("0".repeat(64)), ..packed.clone() };
        assert!(fetch(&forged, &root.join("w3")).await.unwrap_err().to_string().contains("хеш архива не совпал"));
        assert!(!root.join("w3/unpacked").exists(), "архив с чужим хешем не распаковывается");

        // Каталог: имя → архив рядом с каталогом и его хеш.
        let catalog = root.join("catalog.json");
        fs::write(&catalog, format!(r#"{{"version":1,"packages":{{"tool":{{"version":"0.1.0","archive":"tool.tar.gz","sha256":"{sha}"}}}}}}"#)).unwrap();
        let listed = from_catalog(&catalog.to_string_lossy(), "tool").await.unwrap();
        assert_eq!(listed.sha256.as_deref(), Some(sha.as_str()));
        assert!(fetch(&listed, &root.join("w4")).await.unwrap().join("package.yml").is_file());
        assert_eq!(listed.origin(), from_catalog(&catalog.to_string_lossy(), "tool").await.unwrap().origin());
        assert_ne!(listed.origin(), packed.origin(), "тот же архив не из каталога — другой источник");
        // Запись ведёт на пакет с другим именем или другой версии.
        for (index, (name, version)) in [("cute-widget", "0.1.0"), ("tool", "0.2.0")].into_iter().enumerate() {
            fs::write(&catalog, format!(r#"{{"version":1,"packages":{{"{name}":{{"version":"{version}","archive":"tool.tar.gz","sha256":"{sha}"}}}}}}"#)).unwrap();
            let forged = from_catalog(&catalog.to_string_lossy(), name).await.unwrap();
            let refusal = fetch(&forged, &root.join(format!("f{index}"))).await.unwrap_err().to_string();
            assert!(refusal.contains(&format!("обещает «{name}» {version}, в архиве «tool» 0.1.0")), "{refusal}");
        }
        fs::write(&catalog, format!(r#"{{"version":1,"packages":{{"tool":{{"version":"0.1.0","archive":"tool.tar.gz","sha256":"{sha}"}}}}}}"#)).unwrap();
        assert!(from_catalog(&catalog.to_string_lossy(), "nobody").await.unwrap_err().to_string().contains("Есть: tool"));

        // Git: репозиторий клонируется, пакет лежит в подпапке.
        let repo = root.join("repo.git");
        package(&repo.join("packages/tool"));
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
        git(&["init", "--quiet", "--initial-branch", "main"]);
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "пакет"]);
        let cloned = Source { location: repo.to_string_lossy().into(), reference: Some("main".into()), subdir: Some("packages/tool".into()), ..Source::default() };
        assert!(fetch(&cloned, &root.join("w5")).await.unwrap().ends_with("repo/packages/tool"));
    }

    #[tokio::test]
    async fn unsafe_sources_are_refused() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        // Ссылка в архиве: пакет состоит только из файлов и папок.
        let file = root.join("link.tar.gz");
        archive(&file, |builder| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            builder.append_link(&mut header, "tool/hosts", "/etc/hosts").unwrap();
        });
        let linked = Source { location: file.to_string_lossy().into(), ..Source::default() };
        assert!(fetch(&linked, &root.join("w1")).await.unwrap_err().to_string().contains("не файл и не папка"));

        let remote = |location: &str, sha256: Option<&str>| Source { location: location.into(), sha256: sha256.map(str::to_string), ..Source::default() };
        let no_hash = fetch(&remote("https://example.com/tool.tar.gz", None), root).await.unwrap_err();
        assert!(no_hash.to_string().contains("только со сверкой"));
        let plain = fetch(&remote("http://example.com/tool.tar.gz", Some("00")), root).await.unwrap_err();
        assert!(plain.to_string().contains("только по https"));
        let option = fetch(&remote("--upload-pack=touch /tmp/x", None), root).await.unwrap_err();
        assert!(option.to_string().contains("нет"), "{option}");
        let outside = Source { location: root.to_string_lossy().into(), subdir: Some("../x".into()), ..Source::default() };
        assert!(fetch(&outside, root).await.unwrap_err().to_string().contains("внутри источника"));
    }
}
