//! Якорь — зафиксированное состояние рабочего дерева. В репозитории git это
//! объект-дерево (состояние можно восстановить), вне git — хеш-манифест
//! (отвечает лишь, изменилось ли дерево). Перенос `domain/anchor`.

use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};

use crate::make_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Git,
    Manifest,
    /// Корень плюс объявленные вложенные репозитории (`project.nested_repos`): у каждой части свой якорь git.
    Composite,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Git => "git",
            Kind::Manifest => "manifest",
            Kind::Composite => "composite",
        }
    }

    /// Способ по имени из записи шага; запись без имени снята git.
    pub fn parse(name: Option<&str>) -> Self {
        match name {
            Some("manifest") => Kind::Manifest,
            Some("composite") => Kind::Composite,
            _ => Kind::Git,
        }
    }

    /// Каким способом фиксируется состояние каталога: объявленный состав вложенных репозиториев — составным.
    pub fn detect(dir: &Path, nested: &[String]) -> Self {
        if !nested.is_empty() {
            return Kind::Composite;
        }
        if is_git_worktree(dir) { Kind::Git } else { Kind::Manifest }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub kind: Kind,
    pub id: String,
}

impl Anchor {
    /// Можно ли по якорю восстановить содержимое дерева.
    pub fn restorable(&self) -> bool {
        matches!(self.kind, Kind::Git | Kind::Composite)
    }
}

/// Команда git в каталоге; `None` — git отказал.
pub(crate) fn git_in(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(["-c", "core.quotePath=false"]).args(args).stdin(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().context("git не запущен")?;
    if !output.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn is_git_worktree(dir: &Path) -> bool {
    git_in(dir, &["rev-parse", "--is-inside-work-tree"], &[]).is_ok_and(|text| text.trim() == "true")
}

/// Вершина ли каталог рабочего дерева собственного репозитория, а не подкаталог чужого.
pub(crate) fn is_own_worktree_root(dir: &Path) -> bool {
    if !is_git_worktree(dir) {
        return false;
    }
    let Ok(top) = git_in(dir, &["rev-parse", "--show-toplevel"], &[]) else { return false };
    matches!((fs::canonicalize(top.trim()), fs::canonicalize(dir)), (Ok(top), Ok(own)) if top == own)
}

/// Порядок строк JavaScript: по единицам UTF-16.
pub(crate) fn js_sort(items: &mut [String]) {
    items.sort_by_cached_key(|item| item.encode_utf16().collect::<Vec<u16>>());
}

/// Канонический состав вложенных репозиториев: отсортированный.
pub(crate) fn canonical_nested(nested: &[String]) -> Vec<String> {
    let mut sorted = nested.to_vec();
    js_sort(&mut sorted);
    sorted
}

/// Составная часть якоря: объявленные вложенные репозитории в каноническом порядке.
struct Composite {
    nested: Vec<String>,
    /// Первые 12 знаков sha256 от состава, склеенного переводами строк.
    fingerprint: String,
    root: Box<Anchorer>,
    state_dir: PathBuf,
    scope: String,
    /// Якоря частей заводятся по требованию: первое слово об отсутствующей части — за проверками составного якоря.
    parts: Vec<OnceLock<Anchorer>>,
}

/// Разобрать идентификатор составного якоря в действующий состав: дерево корня и деревья частей.
pub(crate) fn split_composite<'a>(id: &'a str, nested: &[String]) -> std::result::Result<(&'a str, Vec<&'a str>), String> {
    let segments: Vec<&str> = id.split('+').collect();
    let shaped = segments.len() >= 2 && segments[0].len() == 12 && segments[0].bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) && segments[1..].iter().all(|part| !part.is_empty());
    if !shaped {
        return Err(format!("идентификатор {id} не в форме составного якоря"));
    }
    let canonical = canonical_nested(nested);
    if segments[0] != fingerprint_of(&canonical) || segments.len() - 2 != canonical.len() {
        return Err(format!("состав вложенных репозиториев состояния {id} не совпадает с действующим ({})", if canonical.is_empty() { "(нет)".to_string() } else { canonical.join(", ") }));
    }
    Ok((segments[1], segments[2..].to_vec()))
}

fn fingerprint_of(nested: &[String]) -> String {
    hex(&Sha256::digest(nested.join("\n").as_bytes()))[..12].to_string()
}

impl Composite {
    fn part(&self, index: usize) -> Result<&Anchorer> {
        let slot = &self.parts[index];
        if let Some(part) = slot.get() {
            return Ok(part);
        }
        let dir = self.root.dir.join(&self.nested[index]);
        if !is_git_worktree(&dir) {
            bail!("Каталог {} не является рабочим деревом git", dir.display());
        }
        let part = Anchorer { kind: Kind::Git, index_file: self.state_dir.join(format!("{}.{index}.index", self.scope)), external: None, store: self.root.store.clone(), read_stores: Vec::new(), composite: None, dir };
        Ok(slot.get_or_init(|| part))
    }

    fn parse<'a>(&self, id: &'a str) -> std::result::Result<(&'a str, Vec<&'a str>), String> {
        split_composite(id, &self.nested)
    }

    fn capture(&self) -> Result<Anchor> {
        let mut ids = vec![self.fingerprint.clone(), self.root.capture()?.id];
        for index in 0..self.nested.len() {
            ids.push(self.part(index)?.capture()?.id);
        }
        Ok(Anchor { kind: Kind::Composite, id: ids.join("+") })
    }

    fn restore(&self, anchor: &Anchor) -> Result<()> {
        if anchor.kind != Kind::Composite {
            bail!("Состояние снято не составным способом и восстановлению этим способом не подлежит");
        }
        let (root, parts) = self.parse(&anchor.id).map_err(anyhow::Error::msg)?;
        // Проверка идёт до первой записи: наполовину приведённого дерева не остаётся.
        for relative in &self.nested {
            if !is_own_worktree_root(&self.root.dir.join(relative)) {
                bail!("Состояние {} снято составным способом, а часть {relative} в этом каталоге не является рабочим деревом своего репозитория", anchor.id);
            }
        }
        // Корень, затем части: выкладка корня может двигать запись gitlink.
        self.root.restore(&git_anchor(root))?;
        for (index, part) in parts.into_iter().enumerate() {
            self.part(index)?.restore(&git_anchor(part))?;
        }
        Ok(())
    }

    fn restore_paths(&self, anchor: &Anchor, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        if anchor.kind != Kind::Composite {
            bail!("Состояние снято не составным способом и восстановлению этим способом не подлежит");
        }
        let (root, parts) = self.parse(&anchor.id).map_err(anyhow::Error::msg)?;
        // Самый длинный объявленный каталог выигрывает: части, объявленные друг в друге, не путаются.
        let mut by_length: Vec<usize> = (0..self.nested.len()).collect();
        by_length.sort_by_key(|index| std::cmp::Reverse(self.nested[*index].encode_utf16().count()));
        let mut root_paths: Vec<String> = Vec::new();
        let mut part_paths: IndexMap<usize, Vec<String>> = IndexMap::new();
        'paths: for path in paths {
            for index in &by_length {
                let declared = &self.nested[*index];
                // Сам каталог части — запись gitlink: её правит корень.
                if path == declared {
                    break;
                }
                if let Some(rest) = path.strip_prefix(declared.as_str()).and_then(|rest| rest.strip_prefix('/')) {
                    part_paths.entry(*index).or_default().push(rest.to_string());
                    continue 'paths;
                }
            }
            root_paths.push(path.clone());
        }
        if !root_paths.is_empty() {
            self.root.restore_paths(&git_anchor(root), &root_paths)?;
        }
        for (index, rest) in part_paths {
            self.part(index)?.restore_paths(&git_anchor(parts[index]), &rest)?;
        }
        Ok(())
    }

    fn changed_paths(&self, from: &Anchor, to: &Anchor) -> std::result::Result<Vec<String>, String> {
        if from.kind != to.kind {
            return Err(format!("состояния сняты разными способами: {} и {}", from.kind.name(), to.kind.name()));
        }
        if from.id == to.id {
            return Ok(Vec::new());
        }
        if from.kind != Kind::Composite {
            return Err(format!("состояния сняты способом {}, а действующий якорь — составной", from.kind.name()));
        }
        let ((from_root, from_parts), (to_root, to_parts)) = (self.parse(&from.id)?, self.parse(&to.id)?);
        let mut paths = self.root.changed_paths(&git_anchor(from_root), &git_anchor(to_root))?;
        for (index, relative) in self.nested.iter().enumerate() {
            let part = self.part(index).map_err(|error| error.to_string())?;
            paths.extend(part.changed_paths(&git_anchor(from_parts[index]), &git_anchor(to_parts[index]))?.into_iter().map(|path| format!("{relative}/{path}")));
        }
        js_sort(&mut paths);
        Ok(paths)
    }

    fn diff(&self, from: &Anchor, to: &Anchor) -> Result<Option<String>> {
        if from.kind != Kind::Composite || to.kind != Kind::Composite || from.id == to.id {
            return Ok(None);
        }
        let (Ok((from_root, from_parts)), Ok((to_root, to_parts))) = (self.parse(&from.id), self.parse(&to.id)) else { return Ok(None) };
        let mut patch = self.root.diff(&git_anchor(from_root), &git_anchor(to_root))?.unwrap_or_default();
        // Патч части несёт её каталог приставкой путей: файл читается как один документ.
        for (index, relative) in self.nested.iter().enumerate() {
            if from_parts[index] != to_parts[index] {
                patch.push_str(&git_in(&self.root.dir.join(relative), &["diff", "--binary", &format!("--src-prefix=a/{relative}/"), &format!("--dst-prefix=b/{relative}/"), from_parts[index], to_parts[index]], &[])?);
            }
        }
        Ok(Some(patch).filter(|patch| !patch.is_empty()))
    }
}

fn git_anchor(id: &str) -> Anchor {
    Anchor { kind: Kind::Git, id: id.to_string() }
}

/// Правила `.gitignore` корня: простые образцы без отрицаний.
pub(crate) struct IgnoreRules {
    rules: Vec<(Vec<char>, bool, bool)>,
}

/// Совпадение с образцом: `*` — любые знаки кроме `/`, `?` — один такой знак.
fn wildcard(pattern: &[char], text: &[char]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some(('*', rest)) => (0..=text.len()).take_while(|taken| text[..*taken].iter().all(|char| *char != '/')).any(|taken| wildcard(rest, &text[taken..])),
        Some(('?', rest)) => text.first().is_some_and(|char| *char != '/') && wildcard(rest, &text[1..]),
        Some((char, rest)) => text.first() == Some(char) && wildcard(rest, &text[1..]),
    }
}

impl IgnoreRules {
    pub fn load(root: &Path) -> Self {
        let content = fs::read_to_string(root.join(".gitignore")).unwrap_or_default();
        let rules = content
            .split('\n')
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('!'))
            .map(|line| {
                let directory_only = line.ends_with('/');
                let body = line.strip_suffix('/').unwrap_or(line);
                (body.strip_prefix('/').unwrap_or(body).chars().collect(), directory_only, body.contains('/'))
            })
            .collect();
        Self { rules }
    }

    pub fn ignores(&self, relative: &str, is_directory: bool) -> bool {
        let segments: Vec<Vec<char>> = relative.split('/').map(|segment| segment.chars().collect()).collect();
        if relative.split('/').any(|segment| segment == ".git") {
            return true;
        }
        let whole: Vec<char> = relative.chars().collect();
        self.rules.iter().filter(|(_, directory_only, _)| !directory_only || is_directory).any(|(pattern, _, anchored)| if *anchored { wildcard(pattern, &whole) } else { segments.iter().any(|segment| wildcard(pattern, segment)) })
    }
}

/// Файлы каталога, не закрытые правилами игнорирования, в порядке строк JavaScript.
/// Символические ссылки называются по просьбе: отпечаток манифеста их не видит, копия обязана перенести.
pub(crate) fn walk(root: &Path, links: bool) -> Vec<String> {
    fn visit(dir: &Path, prefix: &str, rules: &IgnoreRules, links: bool, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if rules.ignores(&relative, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                visit(&entry.path(), &relative, rules, links, found);
            } else if kind.is_file() || links && kind.is_symlink() {
                found.push(relative);
            }
        }
    }
    let mut found = Vec::new();
    visit(root, "", &IgnoreRules::load(root), links, &mut found);
    found.sort_by_cached_key(|path| path.encode_utf16().collect::<Vec<u16>>());
    found
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn build_manifest(root: &Path) -> String {
    walk(root, false)
        .into_iter()
        .map(|relative| {
            let full = root.join(&relative);
            let executable = fs::metadata(&full).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0);
            format!("{} {} {relative}", if executable { "100755" } else { "100644" }, hex(&Sha256::digest(fs::read(&full).unwrap_or_default())))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Записи манифеста: путь → «режим хеш».
fn manifest_entries(manifest: &str) -> IndexMap<&str, &str> {
    manifest.split('\n').filter(|line| !line.is_empty()).filter_map(|line| line.match_indices(' ').nth(1).map(|(at, _)| (&line[at + 1..], &line[..at]))).collect()
}

/// Снимает и сравнивает состояния одного каталога.
pub(crate) struct Anchorer {
    kind: Kind,
    dir: PathBuf,
    /// Для git: свой индекс, чтобы не трогать индекс пользователя.
    index_file: PathBuf,
    /// Для git: репозиторий, чьи объекты хранят состояния каталога без собственного `.git`.
    external: Option<PathBuf>,
    /// Для манифеста: где лежат тела манифестов.
    store: PathBuf,
    /// Хранилища манифестов других прогонов: по ним читаются состояния, снятые не этим якорем.
    read_stores: Vec<PathBuf>,
    /// Для составного способа: корень и части.
    composite: Option<Composite>,
}

impl Anchorer {
    /// `state_dir` — каталог `anchors` прогона; `repo_dir` — репозиторий проекта для каталога без своего `.git`.
    pub fn new(dir: &Path, state_dir: &Path, kind: Kind, scope: &str, repo_dir: &Path) -> Result<Self> {
        let store = state_dir.join("manifests");
        let mut external = None;
        match kind {
            Kind::Manifest => make_dir(&store)?,
            Kind::Composite => bail!("Внутренняя ошибка: составному якорю не передан состав вложенных репозиториев"),
            Kind::Git => {
                make_dir(state_dir)?;
                if !is_git_worktree(dir) {
                    let git_dir = git_in(repo_dir, &["rev-parse", "--absolute-git-dir"], &[]).map_err(|error| anyhow!("Репозиторий git не найден рядом с {}: {error}", repo_dir.display()))?;
                    external = Some(PathBuf::from(git_dir.trim()));
                }
            }
        }
        Ok(Self { kind, dir: dir.to_path_buf(), index_file: state_dir.join(format!("{scope}.index")), external, store, read_stores: Vec::new(), composite: None })
    }

    /// Якорь способа `kind`; составному нужен объявленный состав `nested`, остальные его не читают.
    pub fn of(dir: &Path, state_dir: &Path, kind: Kind, scope: &str, repo_dir: &Path, nested: &[String]) -> Result<Self> {
        if kind != Kind::Composite {
            return Self::new(dir, state_dir, kind, scope, repo_dir);
        }
        make_dir(state_dir)?;
        // Базу объектов корню составного якоря никто не одалживает: каталог обязан быть рабочим деревом сам.
        if !is_git_worktree(dir) {
            bail!("Каталог {} не является рабочим деревом git", dir.display());
        }
        let store = state_dir.join("manifests");
        let root = Self { kind: Kind::Git, dir: dir.to_path_buf(), index_file: state_dir.join(format!("{scope}.index")), external: None, store: store.clone(), read_stores: Vec::new(), composite: None };
        let nested = canonical_nested(nested);
        let composite = Composite { fingerprint: fingerprint_of(&nested), parts: nested.iter().map(|_| OnceLock::new()).collect(), nested, root: Box::new(root), state_dir: state_dir.to_path_buf(), scope: scope.to_string() };
        Ok(Self { kind, dir: dir.to_path_buf(), index_file: state_dir.join(format!("{scope}.composite")), external: None, store, read_stores: Vec::new(), composite: Some(composite) })
    }

    /// Читать манифесты ещё и из каталога `anchors` другого прогона.
    pub fn reading(mut self, anchors_dir: &Path) -> Self {
        self.read_stores.push(anchors_dir.join("manifests"));
        self
    }

    fn git(&self, args: &[&str], own_index: bool) -> Result<String> {
        let mut env: Vec<(&str, &Path)> = Vec::new();
        if own_index {
            env.push(("GIT_INDEX_FILE", &self.index_file));
        }
        if let Some(git_dir) = &self.external {
            env.push(("GIT_DIR", git_dir));
            env.push(("GIT_WORK_TREE", &self.dir));
        }
        git_in(&self.dir, args, &env)
    }

    /// Снять состояние дерева.
    pub fn capture(&self) -> Result<Anchor> {
        if let Some(composite) = &self.composite {
            return composite.capture();
        }
        match self.kind {
            Kind::Composite => bail!("составной якорь без состава"),
            Kind::Git => {
                self.git(&["add", "-A"], true)?;
                Ok(Anchor { kind: Kind::Git, id: self.git(&["write-tree"], true)?.trim().to_string() })
            }
            Kind::Manifest => {
                let manifest = build_manifest(&self.dir);
                let id = hex(&Sha256::digest(manifest.as_bytes()))[..40].to_string();
                let path = self.store.join(format!("{id}.manifest"));
                if !path.exists() {
                    use std::io::Write;
                    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?.write_all(manifest.as_bytes())?;
                }
                Ok(Anchor { kind: Kind::Manifest, id })
            }
        }
    }

    fn require_git(&self, anchor: &Anchor) -> Result<()> {
        if self.kind != Kind::Git || anchor.kind != Kind::Git {
            bail!("Состояние {} снято хеш-манифестом и восстановлению не подлежит", anchor.id);
        }
        Ok(())
    }

    /// Привести дерево к состоянию якоря целиком.
    pub fn restore(&self, anchor: &Anchor) -> Result<()> {
        if let Some(composite) = &self.composite {
            return composite.restore(anchor);
        }
        self.require_git(anchor)?;
        self.git(&["cat-file", "-e", &format!("{}^{{tree}}", anchor.id)], false).map_err(|_| anyhow!("Объекты состояния {} недоступны в этом репозитории", anchor.id))?;
        self.git(&["add", "-A"], true)?;
        self.git(&["read-tree", "-u", "--reset", &anchor.id], true)?;
        Ok(())
    }

    /// Вернуть названные пути к состоянию якоря: бывшие в нём восстановить, остальные убрать.
    pub fn restore_paths(&self, anchor: &Anchor, paths: &[String]) -> Result<()> {
        if let Some(composite) = &self.composite {
            return composite.restore_paths(anchor, paths);
        }
        // Состояние хеш-манифеста не восстанавливается, даже когда восстанавливать нечего.
        self.require_git(anchor)?;
        if paths.is_empty() {
            return Ok(());
        }
        let listing = self.git(&["ls-tree", "-r", "--name-only", &anchor.id], false)?;
        let present: std::collections::HashSet<&str> = listing.split('\n').filter(|line| !line.is_empty()).collect();
        let (restore, remove): (Vec<&String>, Vec<&String>) = paths.iter().partition(|path| present.contains(path.as_str()));
        if !restore.is_empty() {
            let mut args = vec!["checkout", anchor.id.as_str(), "--"];
            args.extend(restore.iter().map(|path| path.as_str()));
            self.git(&args, true)?;
        }
        for path in remove {
            let full = self.dir.join(path);
            if full.exists() || full.is_symlink() {
                fs::remove_file(&full).with_context(|| format!("не убран {}", full.display()))?;
            }
        }
        Ok(())
    }

    /// Пути, которыми различаются два состояния; ошибка — почему их не сравнить.
    pub fn changed_paths(&self, from: &Anchor, to: &Anchor) -> std::result::Result<Vec<String>, String> {
        if let Some(composite) = &self.composite {
            return composite.changed_paths(from, to);
        }
        if from.kind != to.kind {
            return Err(format!("состояния сняты разными способами: {} и {}", from.kind.name(), to.kind.name()));
        }
        if from.id == to.id {
            return Ok(Vec::new());
        }
        if from.kind != self.kind {
            return Err(format!("состояния сняты способом {}, а действующий якорь — {}", from.kind.name(), if self.kind == Kind::Git { "git" } else { "хеш-манифест" }));
        }
        match self.kind {
            Kind::Composite => Err("составной якорь без состава".to_string()),
            Kind::Git => {
                let output = self.git(&["diff-tree", "-r", "--name-only", "--no-commit-id", &from.id, &to.id], false).map_err(|error| error.to_string())?;
                Ok(output.split('\n').filter(|line| !line.is_empty()).map(str::to_string).collect())
            }
            Kind::Manifest => {
                let read = |anchor: &Anchor| std::iter::once(&self.store).chain(&self.read_stores).find_map(|store| fs::read_to_string(store.join(format!("{}.manifest", anchor.id))).ok());
                let (Some(before), Some(after)) = (read(from), read(to)) else { return Err("тело манифеста недоступно".to_string()) };
                let (left, right) = (manifest_entries(&before), manifest_entries(&after));
                let mut paths: Vec<String> = left.iter().filter(|(path, entry)| right.get(*path) != Some(entry)).map(|(path, _)| path.to_string()).collect();
                paths.extend(right.keys().filter(|path| !left.contains_key(*path)).map(|path| path.to_string()));
                paths.sort_by_cached_key(|path| path.encode_utf16().collect::<Vec<u16>>());
                Ok(paths)
            }
        }
    }

    /// Патч между состояниями; есть только у git и только когда они различаются.
    pub fn diff(&self, from: &Anchor, to: &Anchor) -> Result<Option<String>> {
        if let Some(composite) = &self.composite {
            return composite.diff(from, to);
        }
        if self.kind != Kind::Git || from.kind != Kind::Git || to.kind != Kind::Git || from.id == to.id {
            return Ok(None);
        }
        let patch = self.git(&["diff", "--binary", &from.id, &to.id], false)?;
        Ok(Some(patch).filter(|patch| !patch.is_empty()))
    }
}

impl Drop for Anchorer {
    /// Свой индекс — служебный файл: вместе с якорщиком он уходит.
    fn drop(&mut self) {
        if self.kind == Kind::Git {
            let _ = fs::remove_file(&self.index_file);
        }
    }
}
