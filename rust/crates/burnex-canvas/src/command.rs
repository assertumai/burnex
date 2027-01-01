//! Команды `burnex canvas`: интерфейс агента. Ответ — один документ JSON в stdout,
//! отказ — `{ "error", "conflicts" }` там же и код 1.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};

use crate::export::{png, select, svg};
use crate::geometry::{Rect, bounds};
use crate::layout::{Direction, layout};
use crate::model::{HUMAN, Kind, Objects, Op, Refusal, is_id};
use crate::palette::Theme;
use crate::store::{Board, Store, layout_ops};

/// Навык агента: едет в исполняемом файле и отключается вместе с пакетом.
pub const SKILL: &str = include_str!("../SKILL.md");

const HELP: &str = "\
burnex canvas — бесконечная доска проекта. Ответ каждой команды — JSON

  burnex canvas list                          Доски проекта
  burnex canvas create <название> [--id <имя>]
  burnex canvas read <доска> [отбор]          Объекты доски: id, rev и поля
  burnex canvas apply <доска> [файл|-] --by <агент> [--force]
                                              Применить пачку операций из файла или stdin
  burnex canvas layout <доска> [отбор] [--direction right|down] --by <агент>
                                              Разложить схему по стрелкам
  burnex canvas image <доска> <файл> [--id <id>] [--x N --y N] [--w N --h N] [--text <описание>] --by <агент>
                                              Положить изображение на доску
  burnex canvas export <доска> --out <файл.png|файл.svg> [отбор] [--theme light|dark] [--scale N]
                                              Картинка доски: PNG можно открыть и посмотреть
  burnex canvas rename <доска> <название>
  burnex canvas delete <доска> --yes          Удалить доску с изображениями
  burnex canvas skill [--install claude|codex|cursor]
                                              Показать навык агента или поставить его в проект

Отбор: --ids a,b | --frame <id рамки> | --area x,y,w,h

Пачка: { \"ops\": [ … ] }, применяется целиком или не применяется
  { \"op\": \"add\", \"object\": { \"id\": \"api\", \"type\": \"shape\", \"shape\": \"rounded\", \"text\": \"API\" } }
  { \"op\": \"update\", \"id\": \"api\", \"rev\": \"<из read>\", \"set\": { \"color\": \"blue\", \"text\": null } }
  { \"op\": \"delete\", \"id\": \"api\", \"rev\": \"<из read>\" }
  rev обязателен: объект, который успели изменить, не затирается. --force снимает проверку

Объекты: без x, y встают справа от остальных, без w, h получают размер по тексту
  sticky     text, color, size
  text       text, color, size
  doc        text в Markdown, color
  shape      shape: rect rounded ellipse diamond hexagon cylinder
                    browser phone button input placeholder; text, color, size
  frame      text — заголовок, color; внутри то, чей центр в рамке
  connector  from, to: id или [x, y]; text, line: elbow straight curve;
             arrow: end start both none; dash: true; color
  image      src, text; создаёт команда image
  draw       points «x,y x,y …» от x, y объекта; stroke, color
  color: gray red orange yellow green teal blue violet pink; size: s m l xl; z — порядок наложения
";

/// Разобранный вызов: слова и флаги. Незнакомый флаг — отказ, а не пропуск.
struct Call {
    words: Vec<String>,
    flags: Map<String, Value>,
}

impl Call {
    fn parse(args: &[String], known: &[&str], switches: &[&str]) -> Result<Self> {
        let (mut words, mut flags) = (Vec::new(), Map::new());
        let mut rest = args.iter();
        while let Some(word) = rest.next() {
            let Some(name) = word.strip_prefix("--") else {
                words.push(word.clone());
                continue;
            };
            let (name, inline) = name.split_once('=').map_or((name, None), |(name, value)| (name, Some(value.to_string())));
            let value = if switches.contains(&name) && inline.is_none() {
                json!(true)
            } else if known.contains(&name) {
                json!(match inline {
                    Some(value) => value,
                    None => rest.next().with_context(|| format!("после --{name} нужно значение"))?.clone(),
                })
            } else {
                return Err(anyhow!("неизвестный флаг --{name}. Справка: burnex canvas --help"));
            };
            if flags.insert(name.to_string(), value).is_some() {
                return Err(anyhow!("флаг --{name} задан дважды"));
            }
        }
        Ok(Self { words, flags })
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.flags.get(name).and_then(Value::as_str)
    }

    fn number(&self, name: &str) -> Result<Option<f64>> {
        self.text(name).map(|text| text.parse::<f64>().ok().filter(|value| value.is_finite()).with_context(|| format!("--{name}: нужно число"))).transpose()
    }

    fn on(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }

    /// Ровно столько слов, сколько ждёт команда.
    fn exactly<const N: usize>(&self, usage: &str) -> Result<[&str; N]> {
        let words: Vec<&str> = self.words.iter().map(String::as_str).collect();
        words.try_into().map_err(|_| anyhow!("вызов: burnex canvas {usage}"))
    }

    /// Чьей подписью ляжет правка.
    fn by(&self) -> Result<String> {
        let by = self.text("by").unwrap_or("agent");
        if by == HUMAN || !is_id(by) {
            return Err(anyhow!("--by: имя агента латиницей, например claude; «{HUMAN}» — подпись правок с экрана"));
        }
        Ok(by.to_string())
    }

    /// Объекты, названные отбором; `None` — отбора нет.
    fn chosen(&self, board: &Board) -> Result<Option<Objects>> {
        if ["ids", "frame", "area"].iter().filter(|name| self.on(name)).count() > 1 {
            return Err(anyhow!("отбор один: --ids, --frame или --area"));
        }
        let known = |id: &str| board.objects.get(id).with_context(|| format!("на доске нет объекта {id}"));
        if let Some(ids) = self.text("ids") {
            let ids: BTreeSet<String> = ids.split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
            ids.iter().try_for_each(|id| known(id).map(drop))?;
            return Ok(Some(select(&board.objects, Some(&ids), None)));
        }
        if let Some(frame) = self.text("frame") {
            let object = known(frame)?;
            let area = object.rect().filter(|_| object.kind == Kind::Frame).with_context(|| format!("{frame} — не рамка"))?;
            let ids = board.objects.iter().filter(|(id, object)| *id == frame || object.rect().is_some_and(|rect| area.holds(rect.center()))).map(|(id, _)| id.clone()).collect();
            return Ok(Some(select(&board.objects, Some(&ids), None)));
        }
        if let Some(area) = self.text("area") {
            let sides: Option<Vec<f64>> = area.split(',').map(|side| side.trim().parse().ok()).collect();
            let Some([x, y, w, h]) = sides.as_deref().and_then(|sides| <[f64; 4]>::try_from(sides).ok()) else { return Err(anyhow!("--area: четыре числа x,y,w,h")) };
            return Ok(Some(select(&board.objects, None, Some(Rect { x, y, w, h }))));
        }
        Ok(None)
    }
}

const PICK: [&str; 3] = ["ids", "frame", "area"];

fn read_view(board: &Board, shown: &Objects) -> Value {
    let all = bounds(shown.values().filter_map(crate::model::Object::rect));
    json!({
        "board": board.id,
        "title": board.title,
        "version": board.version,
        "bounds": all.map(|rect| [rect.x, rect.y, rect.w, rect.h]),
        "objects": shown.iter().map(|(id, object)| object.view(id)).collect::<Vec<_>>(),
    })
}

/// Итог правки: ревизии нужны для следующей, место — чтобы ставить рядом.
fn done_view(board: &Board, done: &crate::model::Applied) -> Value {
    let brief = |id: &String| {
        let object = &done.objects[id];
        let mut view = Map::from_iter([("id".to_string(), json!(id)), ("rev".to_string(), json!(object.rev()))]);
        view.extend(object.fields().into_iter().filter(|(name, _)| ["x", "y", "w", "h"].contains(&name.as_str())));
        Value::Object(view)
    };
    json!({ "board": board.id, "version": board.version, "changed": done.changed.iter().map(brief).collect::<Vec<_>>(), "removed": done.removed.keys().collect::<Vec<_>>() })
}

fn parse_ops(text: &str) -> Result<Vec<Op>> {
    let mut document: Value = serde_json::from_str(text).context("пачка операций — не JSON")?;
    let ops = match &mut document {
        Value::Object(fields) => fields.get_mut("ops").map(Value::take).context("в пачке нет ключа ops")?,
        other => other.take(),
    };
    let Value::Array(ops) = ops else { return Err(anyhow!("ops: нужен список операций")) };
    ops.into_iter().enumerate().map(|(index, op)| serde_json::from_value(op).with_context(|| format!("операция {index} не разобрана"))).collect()
}

fn ops_of(values: Vec<Value>) -> Result<Vec<Op>> {
    values.into_iter().map(|value| serde_json::from_value(value).context("операция раскладки")).collect()
}

/// Поставить навык туда, где его ищет агент. Файл, который человек правил, не перезаписывается.
fn install_skill(agent: &str, project: &Path) -> Result<Value> {
    let folder = match agent {
        "claude" => ".claude",
        "codex" => ".agents",
        "cursor" => ".cursor",
        other => return Err(anyhow!("--install {other}: есть claude, codex и cursor")),
    };
    let file = project.join(folder).join("skills/burnex-canvas/SKILL.md");
    match fs::read_to_string(&file) {
        Ok(text) if text == SKILL => {}
        Ok(_) => return Err(anyhow!("{} уже есть и отличается от поставляемого навыка: удалите его, чтобы поставить заново", file.display())),
        Err(_) => {
            fs::create_dir_all(file.parent().expect("у файла есть папка")).and_then(|()| fs::write(&file, SKILL)).with_context(|| format!("не записан {}", file.display()))?;
        }
    }
    Ok(json!({ "skill": file }))
}

/// `cabinet` — каталог `.burnex` проекта.
fn answer(command: &str, args: &[String], project: &Path, cabinet: &Path) -> Result<Value> {
    let store = Store::new(cabinet);
    match command {
        "list" => {
            let [] = Call::parse(args, &[], &[])?.exactly("list")?;
            Ok(json!({ "boards": store.list() }))
        }
        "create" => {
            let call = Call::parse(args, &["id"], &[])?;
            let [title] = call.exactly("create <название> [--id <имя>]")?;
            let board = store.create(title, call.text("id"))?;
            Ok(json!({ "board": board.id, "title": board.title, "version": board.version, "file": store.file(&board.id)? }))
        }
        "read" => {
            let call = Call::parse(args, &PICK, &[])?;
            let [board] = call.exactly("read <доска> [--ids a,b | --frame <id> | --area x,y,w,h]")?;
            let board = store.read(board)?;
            Ok(read_view(&board, call.chosen(&board)?.as_ref().unwrap_or(&board.objects)))
        }
        "apply" => {
            let call = Call::parse(args, &["by"], &["force"])?;
            let (board, source) = match call.words.as_slice() {
                [board] => (board, "-"),
                [board, source] => (board, source.as_str()),
                _ => return Err(anyhow!("вызов: burnex canvas apply <доска> [файл|-] --by <агент>")),
            };
            let by = call.by()?;
            let text = if source == "-" {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text).context("stdin не прочитан")?;
                text
            } else {
                fs::read_to_string(source).with_context(|| format!("не прочитан {source}"))?
            };
            let (board, done) = store.apply(board, parse_ops(&text)?, &by, call.on("force"))?;
            Ok(done_view(&board, &done))
        }
        "layout" => {
            let call = Call::parse(args, &[&PICK[..], &["by", "direction"]].concat(), &[])?;
            let [board] = call.exactly("layout <доска> [отбор] [--direction right|down] --by <агент>")?;
            let by = call.by()?;
            let direction = match call.text("direction") {
                None | Some("right") => Direction::Right,
                Some("down") => Direction::Down,
                Some(other) => return Err(anyhow!("--direction {other}: есть right и down")),
            };
            let board = store.read(board)?;
            let only: Option<BTreeSet<String>> = call.chosen(&board)?.map(|objects| objects.into_keys().collect());
            let ops = ops_of(layout_ops(&board.objects, &layout(&board.objects, only.as_ref(), direction)))?;
            let (board, done) = store.apply(&board.id, ops, &by, false)?;
            Ok(done_view(&board, &done))
        }
        "image" => {
            let call = Call::parse(args, &["by", "id", "x", "y", "w", "h", "text"], &[])?;
            let [board, file] = call.exactly("image <доска> <файл> [--id <id>] [--x N --y N] [--w N --h N] [--text <описание>] --by <агент>")?;
            let by = call.by()?;
            let bytes = fs::read(file).with_context(|| format!("не прочитан {file}"))?;
            let mut object = Map::from_iter([("type".to_string(), json!("image")), ("src".to_string(), json!(store.add_image(board, &bytes)?))]);
            for name in ["x", "y", "w", "h"] {
                object.extend(call.number(name)?.map(|value| (name.to_string(), json!(value))));
            }
            // Незаданная сторона — по пропорциям снимка, чтобы он не стоял в полях.
            if let Ok(pixels) = imagesize::blob_size(&bytes) {
                let (w, h) = (pixels.width.max(1) as f64, pixels.height.max(1) as f64);
                match (call.number("w")?, call.number("h")?) {
                    (None, None) => {
                        let scale = (480.0 / w.max(h)).min(1.0);
                        object.extend([("w".to_string(), json!((w * scale).max(1.0))), ("h".to_string(), json!((h * scale).max(1.0)))]);
                    }
                    (Some(side), None) => drop(object.insert("h".into(), json!((side * h / w).max(1.0)))),
                    (None, Some(side)) => drop(object.insert("w".into(), json!((side * w / h).max(1.0)))),
                    _ => {}
                }
            }
            for name in ["id", "text"] {
                object.extend(call.text(name).map(|value| (name.to_string(), json!(value))));
            }
            let (board, done) = store.apply(board, vec![Op::Add { object }], &by, false)?;
            Ok(done_view(&board, &done))
        }
        "export" => {
            let call = Call::parse(args, &[&PICK[..], &["out", "theme", "scale"]].concat(), &[])?;
            let [board] = call.exactly("export <доска> --out <файл.png|файл.svg> [отбор] [--theme light|dark] [--scale N]")?;
            let out = PathBuf::from(call.text("out").context("нужен --out <файл.png|файл.svg>")?);
            let theme = match call.text("theme") {
                None | Some("light") => Theme::Light,
                Some("dark") => Theme::Dark,
                Some(other) => return Err(anyhow!("--theme {other}: есть light и dark")),
            };
            let scale = call.number("scale")?.unwrap_or(1.0);
            if !(0.05..=8.0).contains(&scale) {
                return Err(anyhow!("--scale: от 0.05 до 8"));
            }
            let board = store.read(board)?;
            let shown = call.chosen(&board)?;
            let shown = shown.as_ref().unwrap_or(&board.objects);
            let picture = svg(&board.objects, shown, theme, &|src| store.image(&board.id, src));
            let bytes = match out.extension().and_then(|extension| extension.to_str()) {
                Some("svg") => picture.into_bytes(),
                Some("png") => png(&picture, scale)?,
                _ => return Err(anyhow!("--out: имя файла кончается на .png или .svg")),
            };
            fs::write(&out, &bytes).with_context(|| format!("не записан {}", out.display()))?;
            Ok(json!({ "board": board.id, "version": board.version, "file": out.canonicalize().unwrap_or(out), "objects": shown.len() }))
        }
        "rename" => {
            let call = Call::parse(args, &[], &[])?;
            let [board, title] = call.exactly("rename <доска> <название>")?;
            let board = store.rename(board, title)?;
            Ok(json!({ "board": board.id, "title": board.title, "version": board.version }))
        }
        "delete" => {
            let call = Call::parse(args, &[], &["yes"])?;
            let [board] = call.exactly("delete <доска> --yes")?;
            if !call.on("yes") {
                let objects = store.read(board).map(|board| board.objects.len())?;
                return Err(anyhow!("доска «{board}» ({objects} объектов) удаляется вместе с изображениями без возврата. Подтвердить: burnex canvas delete {board} --yes"));
            }
            store.delete(board)?;
            Ok(json!({ "deleted": board }))
        }
        "skill" => {
            let call = Call::parse(args, &["install"], &[])?;
            let [] = call.exactly("skill [--install claude|codex|cursor]")?;
            install_skill(call.text("install").context("нужен --install claude|codex|cursor")?, project)
        }
        other => Err(anyhow!("нет команды «canvas {other}». Справка: burnex canvas --help")),
    }
}

/// Исполнить `burnex canvas …`. Возвращает код завершения.
pub fn run(args: &[String], project: &Path, cabinet: &Path) -> Result<i32> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["--help" | "-h" | "help"] | [_, "--help" | "-h"] => {
            print!("{HELP}");
            return Ok(0);
        }
        ["skill"] => {
            print!("{SKILL}");
            return Ok(0);
        }
        _ => {}
    }
    let (view, code) = match answer(words[0], &args[1..], project, cabinet) {
        Ok(view) => (view, 0),
        Err(error) => {
            let mut view = json!({ "error": format!("{error:#}") });
            if let Some(Refusal::Conflict(conflicts)) = error.downcast_ref::<Refusal>() {
                view["conflicts"] = json!(conflicts);
            }
            (view, 1)
        }
    };
    println!("{}", serde_json::to_string_pretty(&view)?);
    Ok(code)
}
