//! Доски на диске: `<кабинет>/canvas/<доска>/board.yml` и изображения рядом.
//!
//! Файл правят сервер и команды агентов. Каждая запись идёт под замком на каталог
//! `canvas`, через временный файл и переименование: читатель видит доску целиком.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{Applied, Kind, Object, Objects, Op, Refusal, apply, fingerprint, is_id, is_image_name};

const BOARD_FILE: &str = "board.yml";
const MAX_FILE: u64 = 32 * 1024 * 1024;
pub const MAX_IMAGE: usize = 20 * 1024 * 1024;
const MAX_TITLE: usize = 200;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    kind: String,
    title: String,
    #[serde(default)]
    objects: Objects,
}

/// Прочитанная доска. `version` — отпечаток файла.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub id: String,
    pub title: String,
    pub version: String,
    pub objects: Objects,
}

/// Доски одного проекта.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

type Res<T> = Result<T, Refusal>;

fn title_of(title: &str) -> Res<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(Refusal::Invalid(format!("название доски: от 1 до {MAX_TITLE} знаков")));
    }
    Ok(title)
}

/// Имя папки по названию: латиница строчными, остальное — дефис.
fn slug(title: &str) -> String {
    const LETTERS: [(&str, &str); 33] = [
        ("а", "a"), ("б", "b"), ("в", "v"), ("г", "g"), ("д", "d"), ("е", "e"), ("ё", "e"), ("ж", "zh"), ("з", "z"), ("и", "i"), ("й", "y"),
        ("к", "k"), ("л", "l"), ("м", "m"), ("н", "n"), ("о", "o"), ("п", "p"), ("р", "r"), ("с", "s"), ("т", "t"), ("у", "u"), ("ф", "f"),
        ("х", "h"), ("ц", "ts"), ("ч", "ch"), ("ш", "sh"), ("щ", "sch"), ("ъ", ""), ("ы", "y"), ("ь", ""), ("э", "e"), ("ю", "yu"), ("я", "ya"),
    ];
    let latin: String = title.to_lowercase().chars().map(|sign| LETTERS.iter().find(|(from, _)| from.chars().eq([sign])).map_or(sign.to_string(), |(_, to)| to.to_string())).collect();
    let words: Vec<&str> = latin.split(|sign: char| !sign.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let name: String = words.join("-").chars().take(48).collect();
    let name = name.trim_end_matches('-');
    if name.is_empty() { "canvas".into() } else { name.to_string() }
}

/// Вид изображения по первым байтам. SVG не принимается: он может нести скрипт.
fn image_kind(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(("png", "image/png")),
        [0xff, 0xd8, 0xff, ..] => Some(("jpg", "image/jpeg")),
        [b'G', b'I', b'F', b'8', ..] => Some(("gif", "image/gif")),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(("webp", "image/webp")),
        _ => None,
    }
}

fn write_atomic(file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let temporary = file.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, file)).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        anyhow!("не записан {}: {error}", file.display())
    })
}

impl Store {
    /// `cabinet` — каталог `.burnex` проекта.
    pub fn new(cabinet: &Path) -> Self {
        Self { root: cabinet.join("canvas") }
    }

    fn dir(&self, board: &str) -> Res<PathBuf> {
        // Имя приходит из адреса и команды: выйти из каталога досок оно не может.
        if is_id(board) { Ok(self.root.join(board)) } else { Err(Refusal::NotFound(format!("нет доски «{board}»"))) }
    }

    /// Файл доски: за ним следит сервер.
    pub fn file(&self, board: &str) -> Res<PathBuf> {
        Ok(self.dir(board)?.join(BOARD_FILE))
    }

    /// Правка под замком на каталог досок. Замок снимает закрытие файла.
    fn locked<T>(&self, work: impl FnOnce() -> Res<T>) -> Res<T> {
        let lock = File::open(&self.root).with_context(|| format!("не открыт {}", self.root.display()))?;
        lock.lock().with_context(|| format!("не взят замок {}", self.root.display()))?;
        work()
    }

    pub fn read(&self, board: &str) -> Res<Board> {
        let file = self.file(board)?;
        let missing = || Refusal::NotFound(format!("нет доски «{board}». Список: burnex canvas list"));
        let size = match fs::metadata(&file) {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(missing()),
            Err(error) => return Err(anyhow!("не прочитан {}: {error}", file.display()).into()),
        };
        if size > MAX_FILE {
            return Err(Refusal::Invalid(format!("{} больше {} МБ", file.display(), MAX_FILE / 1024 / 1024)));
        }
        let text = fs::read_to_string(&file).with_context(|| format!("не прочитан {}", file.display()))?;
        let broken = |reason: String| Refusal::Invalid(format!("{} не читается: {reason}", file.display()));
        let mut document: Document = yaml_serde::from_str(&text).map_err(|error| broken(error.to_string()))?;
        if document.version != 1 || document.kind != "canvas" {
            return Err(broken("нужны version: 1 и kind: canvas".into()));
        }
        for (id, object) in &mut document.objects {
            if !is_id(id) {
                return Err(broken(format!("негодный id «{id}»")));
            }
            object.normalize().map_err(|reason| broken(format!("{id}: {reason}")))?;
        }
        Ok(Board { id: board.to_string(), title: document.title, version: fingerprint(text.as_bytes(), 12), objects: document.objects })
    }

    fn write(&self, board: &str, title: &str, objects: Objects) -> Res<Board> {
        let document = Document { version: 1, kind: "canvas".into(), title: title.to_string(), objects };
        let text = yaml_serde::to_string(&document).context("доска не записана")?;
        write_atomic(&self.file(board)?, text.as_bytes())?;
        Ok(Board { id: board.to_string(), title: document.title, version: fingerprint(text.as_bytes(), 12), objects: document.objects })
    }

    /// Доски проекта по имени папки. Нечитаемая доска видна вместе с причиной.
    pub fn list(&self) -> Vec<Value> {
        let mut names: Vec<String> = fs::read_dir(&self.root).into_iter().flatten().flatten().filter(|entry| entry.path().join(BOARD_FILE).is_file()).filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| is_id(name)).collect();
        names.sort();
        names
            .into_iter()
            .map(|name| {
                let changed = fs::metadata(self.root.join(&name).join(BOARD_FILE)).and_then(|meta| meta.modified()).ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|elapsed| elapsed.as_millis() as u64);
                match self.read(&name) {
                    Ok(board) => json!({ "board": name, "title": board.title, "objects": board.objects.len(), "version": board.version, "changed_ms": changed }),
                    Err(error) => json!({ "board": name, "title": name, "changed_ms": changed, "error": error.to_string() }),
                }
            })
            .collect()
    }

    /// Новая доска. Без `id` имя папки получается из названия.
    pub fn create(&self, title: &str, id: Option<&str>) -> Res<Board> {
        let title = title_of(title)?;
        if let Some(id) = id.filter(|id| !is_id(id)) {
            return Err(Refusal::Invalid(format!("id доски «{id}»: латинские буквы, цифры, «-» и «_», до 64 знаков")));
        }
        fs::create_dir_all(&self.root).with_context(|| format!("не создан {}", self.root.display()))?;
        self.locked(|| {
            let name = match id {
                Some(id) if self.root.join(id).exists() => return Err(Refusal::Invalid(format!("доска «{id}» уже есть"))),
                Some(id) => id.to_string(),
                None => {
                    let base = slug(&title);
                    (1..).map(|number| if number == 1 { base.clone() } else { format!("{base}-{number}") }).find(|name| !self.root.join(name).exists()).expect("свободное имя найдётся")
                }
            };
            fs::create_dir(self.root.join(&name)).with_context(|| format!("не создана папка доски {name}"))?;
            self.write(&name, &title, Objects::new())
        })
    }

    pub fn rename(&self, board: &str, title: &str) -> Res<Board> {
        let title = title_of(title)?;
        self.read(board)?;
        self.locked(|| {
            let now = self.read(board)?;
            self.write(board, &title, now.objects)
        })
    }

    /// Удалить доску вместе с её изображениями.
    pub fn delete(&self, board: &str) -> Res<()> {
        let dir = self.dir(board)?;
        if !self.file(board)?.is_file() {
            return Err(Refusal::NotFound(format!("нет доски «{board}»")));
        }
        self.locked(|| Ok(fs::remove_dir_all(&dir).with_context(|| format!("не удалена {}", dir.display()))?))
    }

    /// Применить пачку к тому, что лежит на диске сейчас.
    pub fn apply(&self, board: &str, ops: Vec<Op>, by: &str, force: bool) -> Res<(Board, Applied)> {
        // Отказ о доске, которой нет, не должен зависеть от каталога досок.
        self.read(board)?;
        self.locked(|| {
            let now = self.read(board)?;
            let done = apply(&now.objects, ops, by, force)?;
            for id in &done.changed {
                let object = &done.objects[id];
                if let Some(src) = object.src.as_deref().filter(|_| object.kind == Kind::Image)
                    && self.image(board, src).is_none()
                {
                    return Err(Refusal::Invalid(format!("изображение {id}: у доски нет файла {src}")));
                }
            }
            let written = if done.changed.is_empty() && done.removed.is_empty() { now } else { self.write(board, &now.title, done.objects.clone())? };
            Ok((written, done))
        })
    }

    /// Положить изображение рядом с доской. Имя — отпечаток: одинаковые файлы не множатся.
    pub fn add_image(&self, board: &str, bytes: &[u8]) -> Res<String> {
        let (extension, _) = image_kind(bytes).ok_or_else(|| Refusal::Invalid("изображение: нужен PNG, JPEG, GIF или WebP".into()))?;
        if bytes.len() > MAX_IMAGE {
            return Err(Refusal::Invalid(format!("изображение больше {} МБ", MAX_IMAGE / 1024 / 1024)));
        }
        self.read(board)?;
        let name = format!("{}.{extension}", fingerprint(bytes, 16));
        self.locked(|| {
            let file = self.dir(board)?.join(&name);
            if !file.exists() {
                write_atomic(&file, bytes)?;
            }
            Ok(())
        })?;
        Ok(name)
    }

    /// Файл изображения доски и его вид. Ссылка вместо файла не читается: она может вести куда угодно.
    pub fn image(&self, board: &str, name: &str) -> Option<(Vec<u8>, &'static str)> {
        let file = self.dir(board).ok()?.join(name);
        if !is_image_name(name) || !fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_IMAGE as u64) {
            return None;
        }
        let bytes = fs::read(file).ok()?;
        let (_, mime) = image_kind(&bytes)?;
        Some((bytes, mime))
    }
}

/// Операции раскладки: только место и размер, с прежними значениями.
pub fn layout_ops(objects: &Objects, places: &std::collections::BTreeMap<String, crate::geometry::Rect>) -> Vec<Value> {
    places
        .iter()
        .filter_map(|(id, rect)| {
            let object: &Object = objects.get(id)?;
            let mut moved = object.clone();
            (moved.x, moved.y, moved.w, moved.h) = (Some(rect.x), Some(rect.y), Some(rect.w), Some(rect.h));
            let (before, after) = (object.content(), moved.content());
            let differs: Vec<&String> = ["x", "y", "w", "h"].iter().filter_map(|name| after.get_key_value(*name)).filter(|(name, value)| before.get(*name) != Some(value)).map(|(name, _)| name).collect();
            if differs.is_empty() {
                return None;
            }
            let pick = |fields: &serde_json::Map<String, Value>| differs.iter().map(|name| ((*name).clone(), fields[*name].clone())).collect::<serde_json::Map<_, _>>();
            Some(json!({ "op": "update", "id": id, "was": pick(&before), "set": pick(&after) }))
        })
        .collect()
}
