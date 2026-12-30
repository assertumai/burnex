//! Якорь — зафиксированное состояние рабочего дерева. В репозитории git это
//! объект-дерево (состояние можно восстановить), вне git — хеш-манифест
//! (отвечает лишь, изменилось ли дерево). Перенос `domain/anchor`.

use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};

use crate::make_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Git,
    Manifest,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Git => "git",
            Kind::Manifest => "manifest",
        }
    }

    /// Каким способом фиксируется состояние каталога.
    pub fn detect(dir: &Path) -> Self {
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
        self.kind == Kind::Git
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
pub(crate) fn walk_files(root: &Path) -> Vec<String> {
    fn visit(dir: &Path, prefix: &str, rules: &IgnoreRules, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if rules.ignores(&relative, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                visit(&entry.path(), &relative, rules, found);
            } else if kind.is_file() {
                found.push(relative);
            }
        }
    }
    let mut found = Vec::new();
    visit(root, "", &IgnoreRules::load(root), &mut found);
    found.sort_by_cached_key(|path| path.encode_utf16().collect::<Vec<u16>>());
    found
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn build_manifest(root: &Path) -> String {
    walk_files(root)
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
}

impl Anchorer {
    /// `state_dir` — каталог `anchors` прогона; `repo_dir` — репозиторий проекта для каталога без своего `.git`.
    pub fn new(dir: &Path, state_dir: &Path, kind: Kind, scope: &str, repo_dir: &Path) -> Result<Self> {
        let store = state_dir.join("manifests");
        let mut external = None;
        match kind {
            Kind::Manifest => make_dir(&store)?,
            Kind::Git => {
                make_dir(state_dir)?;
                if !is_git_worktree(dir) {
                    let git_dir = git_in(repo_dir, &["rev-parse", "--absolute-git-dir"], &[]).map_err(|error| anyhow!("Репозиторий git не найден рядом с {}: {error}", repo_dir.display()))?;
                    external = Some(PathBuf::from(git_dir.trim()));
                }
            }
        }
        Ok(Self { kind, dir: dir.to_path_buf(), index_file: state_dir.join(format!("{scope}.index")), external, store, read_stores: Vec::new() })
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
        match self.kind {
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
        self.require_git(anchor)?;
        self.git(&["cat-file", "-e", &format!("{}^{{tree}}", anchor.id)], false).map_err(|_| anyhow!("Объекты состояния {} недоступны в этом репозитории", anchor.id))?;
        self.git(&["add", "-A"], true)?;
        self.git(&["read-tree", "-u", "--reset", &anchor.id], true)?;
        Ok(())
    }

    /// Вернуть названные пути к состоянию якоря: бывшие в нём восстановить, остальные убрать.
    pub fn restore_paths(&self, anchor: &Anchor, paths: &[String]) -> Result<()> {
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
