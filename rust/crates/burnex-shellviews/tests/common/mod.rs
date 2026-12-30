//! Общая обвязка тестов: один и тот же временный дом отдаётся эталону (модули
//! `dist/` движка на Node, `tests/ref.mjs`) и модели Rust; сравниваются ответ
//! и файлы после вызова.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use burnex_shellviews::{Reply, Roots};
use serde_json::{Value, json};

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

pub struct World {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub project: PathBuf,
}

type Tree = BTreeMap<PathBuf, Vec<u8>>;

fn read_tree(dir: &Path, tree: &mut Tree) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            read_tree(&path, tree);
        } else {
            tree.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
}

impl World {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (home, project) = (root.join("home"), root.join("project"));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        fs::create_dir_all(project.join(".burnex")).unwrap();
        Self { _tmp: tmp, root, home, project }
    }

    /// Записать файл по пути от корня мира (`home/.burnex/routes.yml`).
    pub fn write(&self, rel: &str, text: &str) -> &Self {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }

    pub fn read(&self, rel: &str) -> Option<String> {
        fs::read_to_string(self.root.join(rel)).ok()
    }

    pub fn tree(&self) -> Tree {
        let mut tree = Tree::new();
        read_tree(&self.root, &mut tree);
        tree
    }

    fn restore(&self, tree: &Tree) {
        for path in self.tree().keys().filter(|path| !tree.contains_key(*path)) {
            fs::remove_file(path).unwrap();
        }
        for (path, bytes) in tree {
            if fs::read(path).ok().as_ref() != Some(bytes) {
                fs::write(path, bytes).unwrap();
            }
        }
    }

    pub fn roots(&self, project: bool) -> Roots {
        Roots { home: self.home.clone(), project_root: project.then(|| self.project.clone()), engine_root: repo() }
    }

    /// Ответ эталона: `{status, body}`.
    pub fn reference(&self, op: &str, project: bool, extra: Value) -> Value {
        let mut args = json!({ "home": self.home });
        if project {
            args["projectRoot"] = json!(self.project);
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            args[key] = value.clone();
        }
        let out = Command::new("node")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ref.mjs"))
            .arg(repo().join("dist"))
            .arg(op)
            .arg(args.to_string())
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("LANG", "C.UTF-8")
            .output()
            .unwrap();
        assert!(out.status.success(), "эталон {op}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Вызвать эталон и модель на одном и том же состоянии диска; ответы и
    /// файлы после вызова обязаны совпасть. `body` строится перед каждым вызовом.
    pub fn agree_with(&self, op: &str, project: bool, body: &dyn Fn(&World) -> Option<String>, own: &dyn Fn(&Roots, &str) -> Reply) -> Value {
        let before = self.tree();
        let text = body(self);
        let expected = self.reference(op, project, text.as_ref().map_or(json!({}), |text| json!({ "body": text })));
        let expected_tree = self.tree();
        self.restore(&before);

        let text = body(self);
        let actual = match own(&self.roots(project), text.as_deref().unwrap_or_default()) {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, message)) => json!({ "status": status, "body": { "error": message } }),
        };
        // Сравнение текстом: порядок ключей JSON — часть ответа.
        assert_eq!(serde_json::to_string_pretty(&actual).unwrap(), serde_json::to_string_pretty(&expected).unwrap(), "ответ {op}");
        let actual_tree = self.tree();
        let shown = |tree: &Tree| tree.iter().map(|(path, bytes)| format!("--- {}\n{}", path.display(), String::from_utf8_lossy(bytes))).collect::<Vec<_>>().join("\n");
        assert_eq!(shown(&actual_tree), shown(&expected_tree), "файлы после {op}");
        expected
    }

    pub fn agree(&self, op: &str, project: bool, body: Option<&str>, own: &dyn Fn(&Roots, &str) -> Reply) -> Value {
        self.agree_with(op, project, &|_| body.map(str::to_string), own)
    }
}
