//! Есть ли что обновлять: та же проверка, что у `burnex update` (`src/parts/install/plan.ts`, `checkUpdate`).
//! Ставит обновление сама команда `burnex update`, здесь — только вопрос «есть ли новее».

use std::cmp::Ordering;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::exec::capture;

/// Предел всей проверки, а не каждой команды: экран ждёт ответа, а `git fetch` без сети висит минутами.
const LIMIT: Duration = Duration::from_secs(20);

fn numbers(text: &str) -> Option<[u64; 3]> {
    let parts: Vec<u64> = text.split('.').map(|part| part.parse().ok().filter(|_| part.bytes().all(|byte| byte.is_ascii_digit()))).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Номера строгого тега `vX.Y.Z`.
pub fn strict_tag(tag: &str) -> Option<[u64; 3]> {
    numbers(tag.strip_prefix('v')?)
}

/// Последний строгий тег из вывода `git ls-remote --tags --refs`; пререлизы пропускаются.
pub fn latest_tag(listed: &str) -> Option<String> {
    let tags = listed.lines().filter_map(|line| line.split_whitespace().nth(1)).map(|name| name.strip_prefix("refs/tags/").unwrap_or(name));
    tags.filter_map(|tag| Some((strict_tag(tag)?, tag))).max_by_key(|(parts, _)| *parts).map(|(_, tag)| tag.to_string())
}

/// Версия semver: номера и части пререлиза.
fn semver(version: &str) -> Option<([u64; 3], Vec<&str>)> {
    let version = version.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    let version = version.split_once('+').map_or(version, |(version, _)| version);
    let (core, pre) = version.split_once('-').map_or((version, None), |(core, pre)| (core, Some(pre)));
    let valid = pre.is_none_or(|pre| !pre.is_empty() && pre.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'));
    Some((numbers(core).filter(|_| valid)?, pre.map(|pre| pre.split('.').collect()).unwrap_or_default()))
}

/// Порядок версий semver: пререлиз младше своего выпуска. `None` — хоть одна строка не semver.
fn compare_versions(left: &str, right: &str) -> Option<Ordering> {
    let ((left, left_pre), (right, right_pre)) = (semver(left)?, semver(right)?);
    let pre = || match (left_pre.is_empty(), right_pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => {
            let parts = |parts: &[&str]| parts.iter().map(|part| part.parse::<u64>().map_err(|_| (*part).to_string())).collect::<Vec<_>>();
            // Числовая часть младше словесной.
            let order = |(left, right): (Result<u64, String>, Result<u64, String>)| match (left, right) {
                (Ok(left), Ok(right)) => left.cmp(&right),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(left), Err(right)) => left.cmp(&right),
            };
            let (left, right) = (parts(&left_pre), parts(&right_pre));
            let length = left.len().cmp(&right.len());
            left.into_iter().zip(right).map(order).find(|order| order.is_ne()).unwrap_or(length)
        }
    };
    Some(left.cmp(&right).then_with(pre))
}

fn told(status: &str, reason: String, hint: &str) -> Value {
    json!({ "status": status, "reason": reason, "hint": hint })
}

/// Исход проверки для установки `manifest`. `version` — версия запущенного движка.
pub(crate) async fn check(manifest: &Value, version: Option<&str>, cwd: &Path) -> Value {
    let started = Instant::now();
    // Исчерпанный предел — та же неудача команды: следующая не запускается вовсе.
    let ask = async |argv: &[&str], cwd: &Path| capture(argv, cwd, Some(LIMIT.checked_sub(started.elapsed()).filter(|left| !left.is_zero())?)).await;
    let field = |name: &str| manifest[name].as_str().unwrap_or_default();
    match field("method") {
        "managed" => {
            let repo = field("repo");
            let Some(listed) = ask(&["git", "ls-remote", "--tags", "--refs", repo, "v*"], cwd).await else {
                return told("unknown", format!("Не удалось получить список тегов {repo}"), "Проверьте сеть и доступ к репозиторию либо назовите ссылку явно: burnex update --ref <ссылка>");
            };
            let current = field("ref");
            match latest_tag(&listed) {
                None => told("no-tags", format!("В {repo} нет тегов vX.Y.Z, обновляться не до чего"), "Назовите ссылку явно: burnex update --ref main"),
                // «Уже стоит» — только если стоит ровно этот тег: версия сборки ветки совпала бы с ним при другом коде.
                Some(latest) if latest == current => json!({ "status": "up-to-date", "version": manifest["version"] }),
                Some(latest) => json!({ "status": "available", "current": current, "latest": latest }),
            }
        }
        "checkout" => {
            let dir = field("dir");
            let tree = Path::new(dir);
            let Some(status) = ask(&["git", "status", "--porcelain"], tree).await else {
                return told("unknown", format!("git status в {dir} не удался"), "Каталог из паспорта должен быть git-деревом");
            };
            let detached = ask(&["git", "symbolic-ref", "-q", "HEAD"], tree).await.is_none();
            if !status.trim().is_empty() {
                return told("blocked", format!("В {dir} есть незакоммиченные правки"), "Закоммитьте или отложите их: git pull поверх них упадёт посреди обновления");
            }
            if detached {
                return told("blocked", format!("HEAD в {dir} отцеплен (прежний --ref тегом или sha): git pull тянуть некуда"), "Назовите ссылку явно: burnex update --ref <ветка или тег>");
            }
            // `fetch` не меняет рабочее дерево; без него `@{u}` сравнивался бы с вчерашним состоянием.
            if ask(&["git", "fetch"], tree).await.is_none() {
                return told("unknown", format!("git fetch в {dir} не удался"), "Проверьте сеть и доступ к удалённому репозиторию");
            }
            let current = version.unwrap_or(dir);
            match ask(&["git", "rev-list", "--count", "HEAD..@{u}"], tree).await.and_then(|count| count.trim().parse::<u64>().ok()) {
                None => told("unknown", format!("У текущей ветки в {dir} нет вышестоящей: сравнивать не с чем"), "git branch --set-upstream-to=origin/<ветка>"),
                Some(0) => json!({ "status": "up-to-date", "version": current }),
                Some(commits) => json!({ "status": "available", "current": current, "commits": commits }),
            }
        }
        _ => {
            let package = field("package");
            let Some(version) = version else { return json!({ "status": "available", "current": package }) };
            let viewed = ask(&["npm", "view", package, "version"], cwd).await.unwrap_or_default();
            match viewed.trim() {
                "" => told("unknown", format!("npm view {package} не ответил"), "Проверьте сеть и реестр npm"),
                // Установленная версия новее последней (пререлиз, своя сборка) — не повод предлагать откат.
                latest if latest == version || compare_versions(version, latest).is_some_and(Ordering::is_ge) => json!({ "status": "up-to-date", "version": version }),
                latest => json!({ "status": "available", "current": version, "latest": latest }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_ordered_by_semver() {
        let listed = "a\trefs/tags/v0.9.0\nb\trefs/tags/v0.10.0\nc\trefs/tags/v0.11.0-rc.1\nd\trefs/tags/v1\n";
        assert_eq!(latest_tag(listed).as_deref(), Some("v0.10.0"));
        assert_eq!(latest_tag("a\trefs/tags/main\n"), None);
        for (left, right, expected) in [
            ("1.0.0", "1.0.0", Some(Ordering::Equal)),
            ("v1.10.0", "1.9.9", Some(Ordering::Greater)),
            ("1.0.0-rc.1", "1.0.0", Some(Ordering::Less)),
            ("1.0.0-rc.10", "1.0.0-rc.9", Some(Ordering::Greater)),
            ("1.0.0-1", "1.0.0-a", Some(Ordering::Less)),
            ("1.0.0-a", "1.0.0-a.1", Some(Ordering::Less)),
            ("1.0.0+build", "1.0.0", Some(Ordering::Equal)),
            ("latest", "1.0.0", None),
        ] {
            assert_eq!(compare_versions(left, right), expected, "{left} и {right}");
        }
    }
}
