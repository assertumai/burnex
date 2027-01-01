//! Текст на доске: ширина строк, перенос и разбор Markdown для выгрузки и для размера
//! новых объектов. Ширина считается по средним размерам букв: настоящий шрифт у
//! браузера и у того, кто откроет SVG, всё равно разный.

use crate::model::{Kind, Object, Shape};

pub const LINE_HEIGHT: f64 = 1.35;
/// Поля текста внутри объекта.
pub const PADDING: f64 = 14.0;
const DOC_FONT: f64 = 14.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

/// Строка на экране.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub runs: Vec<Run>,
    pub font: f64,
    /// Отступ слева.
    pub indent: f64,
    /// Расстояние над строкой.
    pub gap: f64,
    /// Черта вместо текста.
    pub rule: bool,
}

impl Row {
    pub fn height(&self) -> f64 {
        self.gap + self.font * LINE_HEIGHT
    }
}

fn letter(sign: char, style: Style) -> f64 {
    if style.mono {
        return 0.61;
    }
    let width = match sign {
        'i' | 'l' | 'j' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.26,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '/' | '-' | ' ' | '"' => 0.33,
        'm' | 'w' | 'M' | 'W' | '@' | 'ш' | 'щ' | 'ю' | 'ж' | 'м' | 'ф' | 'ы' => 0.82,
        'Ш' | 'Щ' | 'Ю' | 'Ж' | 'М' | 'Ф' | 'Ы' => 0.95,
        _ if sign.is_uppercase() => 0.7,
        _ if (sign as u32) >= 0x2e80 => 1.0,
        _ => 0.56,
    };
    if style.bold { width * 1.07 } else { width }
}

pub fn width(text: &str, font: f64, style: Style) -> f64 {
    text.chars().map(|sign| letter(sign, style)).sum::<f64>() * font
}

/// Разложить отрезки по строкам не шире `limit`. Слово длиннее строки режется.
fn wrap(runs: &[Run], font: f64, limit: f64) -> Vec<Vec<Run>> {
    let mut rows: Vec<Vec<Run>> = vec![Vec::new()];
    let mut used = 0.0;
    for run in runs {
        // Слово вместе с пробелами за ним.
        for word in run.text.split_inclusive(' ') {
            let bare = width(word.trim_end(), font, run.style);
            if used > 0.0 && used + bare > limit {
                rows.push(Vec::new());
                used = 0.0;
            }
            let mut piece = String::new();
            for sign in word.chars() {
                let step = letter(sign, run.style) * font;
                if sign != ' ' && used > 0.0 && used + step > limit {
                    push(rows.last_mut().expect("строка есть"), std::mem::take(&mut piece), run.style);
                    rows.push(Vec::new());
                    used = 0.0;
                }
                piece.push(sign);
                used += step;
            }
            push(rows.last_mut().expect("строка есть"), piece, run.style);
        }
    }
    rows
}

fn push(row: &mut Vec<Run>, text: String, style: Style) {
    match row.last_mut() {
        Some(last) if last.style == style => last.text.push_str(&text),
        _ if text.is_empty() => {}
        _ => row.push(Run { text, style }),
    }
}

/// Обычный текст: перевод строки сохраняется.
pub fn plain_rows(text: &str, font: f64, limit: f64) -> Vec<Row> {
    text.split('\n').flat_map(|line| wrap(&[Run { text: line.to_string(), style: Style::default() }], font, limit)).map(|runs| Row { runs, font, indent: 0.0, gap: 0.0, rule: false }).collect()
}

/// Выделение внутри строки: `**жирный**`, `*курсив*`, `` `код` ``, `[текст](адрес)`.
fn inline(text: &str, base: Style) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut rest = text;
    let mut plain = String::new();
    while let Some(sign) = rest.chars().next() {
        let marked = |mark: &str| rest.strip_prefix(mark).and_then(|inner| inner.find(mark).filter(|end| *end > 0).map(|end| (&inner[..end], &inner[end + mark.len()..])));
        let found = if let Some((inner, after)) = marked("`") {
            Some((vec![Run { text: inner.to_string(), style: Style { mono: true, ..base } }], after))
        } else if let Some((inner, after)) = marked("**") {
            Some((inline(inner, Style { bold: true, ..base }), after))
        } else if let Some((inner, after)) = marked("~~") {
            Some((inline(inner, base), after))
        } else if let Some((inner, after)) = marked("*").filter(|(inner, _)| !inner.starts_with(' ')) {
            Some((inline(inner, Style { italic: true, ..base }), after))
        } else if sign == '[' {
            rest[1..].split_once("](").and_then(|(label, after)| after.split_once(')').map(|(_, after)| (inline(label, base), after))).filter(|_| !rest[1..].split("](").next().unwrap_or_default().contains('['))
        } else {
            None
        };
        match found {
            Some((inner, after)) => {
                push(&mut runs, std::mem::take(&mut plain), base);
                runs.extend(inner);
                rest = after;
            }
            None => {
                plain.push(sign);
                rest = &rest[sign.len_utf8()..];
            }
        }
    }
    push(&mut runs, plain, base);
    runs
}

fn list_item(line: &str) -> Option<(String, &str)> {
    let body = line.trim_start();
    if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|mark| body.strip_prefix(mark)) {
        return Some(match (item.strip_prefix("[ ] "), item.strip_prefix("[x] ").or_else(|| item.strip_prefix("[X] "))) {
            (Some(todo), _) => ("☐ ".into(), todo),
            (_, Some(done)) => ("☑ ".into(), done),
            _ => ("• ".into(), item),
        });
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let item = body[digits..].strip_prefix(". ").filter(|_| digits > 0)?;
    Some((format!("{}. ", &body[..digits]), item))
}

/// Документ Markdown строками: заголовки, абзацы, списки, код, цитаты, таблицы, черта.
pub fn markdown_rows(text: &str, limit: f64) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |runs: Vec<Run>, font: f64, indent: f64, gap: f64, mark: Option<String>| {
        let hang = mark.as_ref().map_or(0.0, |mark| width(mark, font, Style::default()).max(16.0));
        for (index, runs) in wrap(&runs, font, (limit - indent - hang).max(font)).into_iter().enumerate() {
            let mut row = Row { runs, font, indent: indent + hang, gap: if index == 0 { gap } else { 0.0 }, rule: false };
            if let Some(mark) = mark.as_ref().filter(|_| index == 0) {
                row.runs.insert(0, Run { text: mark.clone(), style: Style::default() });
                row.indent = indent;
            }
            rows.push(row);
        }
    };
    let mono = Style { mono: true, ..Style::default() };
    let mut paragraph = String::new();
    let mut code = false;
    for line in text.split('\n').chain([""]) {
        let trimmed = line.trim();
        let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
        let heading = (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ');
        let rule = trimmed.len() >= 3 && ["---", "***", "___"].iter().any(|mark| trimmed.starts_with(mark)) && trimmed.bytes().all(|byte| byte == trimmed.as_bytes()[0]);
        let item = list_item(line);
        let fence = trimmed.starts_with("```");
        let special = code || fence || heading || rule || item.is_some() || trimmed.is_empty() || trimmed.starts_with('>') || trimmed.starts_with('|');
        if special && !paragraph.is_empty() {
            add(inline(&std::mem::take(&mut paragraph), Style::default()), DOC_FONT, 0.0, 8.0, None);
        }
        if fence {
            // Поля блока кода: на экране он стоит на своей подложке.
            add(vec![], 8.0, 0.0, 6.0, None);
            code = !code;
        } else if code {
            add(vec![Run { text: line.to_string(), style: mono }], 12.5, 10.0, 0.0, None);
        } else if heading {
            let font = [22.0, 18.0, 16.0, 14.0, 14.0, 14.0][hashes - 1];
            add(inline(trimmed[hashes..].trim(), Style { bold: true, ..Style::default() }), font, 0.0, 10.0, None);
        } else if rule {
            add(vec![Run { text: "―".repeat(3), style: Style::default() }], 8.0, 0.0, 12.0, Some("―rule".into()));
        } else if let Some((mark, body)) = item {
            let depth = (line.len() - line.trim_start().len()) / 2;
            add(inline(body, Style::default()), DOC_FONT, depth as f64 * 16.0, 3.0, Some(mark));
        } else if let Some(quote) = trimmed.strip_prefix('>') {
            add(inline(quote.trim(), Style { italic: true, ..Style::default() }), DOC_FONT, 14.0, 8.0, None);
        } else if trimmed.starts_with('|') {
            // Строка-разделитель шапки таблицы ничего не показывает.
            if trimmed.chars().any(|sign| !"|-: ".contains(sign)) {
                let cells: Vec<&str> = trimmed.trim_matches('|').split('|').map(str::trim).collect();
                add(inline(&cells.join("  │  "), Style::default()), 13.0, 0.0, 9.0, None);
            }
        } else if !trimmed.is_empty() {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(trimmed);
        }
    }
    for row in &mut rows {
        if row.runs.first().is_some_and(|run| run.text == "―rule") {
            row.rule = true;
            row.runs.clear();
        }
    }
    rows
}

fn height(rows: &[Row]) -> f64 {
    rows.iter().map(Row::height).sum()
}

/// Размер нового объекта, у которого автор его не задал: так, чтобы текст поместился.
pub fn default_size(object: &Object) -> (f64, f64) {
    let inner = |w: f64| (w - PADDING * 2.0).max(1.0);
    let text = object.text();
    let font = object.font();
    let sized = |w: f64, least: f64, rows: Vec<Row>| (w, (height(&rows) + PADDING * 2.0).max(object.h.unwrap_or(least)).ceil());
    match object.kind {
        Kind::Sticky => {
            let w = object.w.unwrap_or(180.0);
            sized(w, 180.0, plain_rows(text, font, inner(w)))
        }
        Kind::Doc => {
            let w = object.w.unwrap_or(420.0);
            sized(w, 120.0, markdown_rows(text, inner(w)))
        }
        Kind::Text => {
            let widest = text.split('\n').map(|line| width(line, font, Style::default())).fold(40.0, f64::max);
            let w = object.w.unwrap_or((widest * 1.06 + 12.0).min(600.0)).ceil();
            (w, (height(&plain_rows(text, font, w - 8.0)) + 8.0).ceil())
        }
        Kind::Shape => {
            let (w, h) = match object.shape {
                Some(Shape::Browser) => (640.0, 420.0),
                Some(Shape::Phone) => (280.0, 560.0),
                Some(Shape::Button) => (140.0, 40.0),
                Some(Shape::Input) => (240.0, 40.0),
                Some(Shape::Diamond) => (180.0, 120.0),
                Some(Shape::Placeholder) => (240.0, 160.0),
                _ => (180.0, 80.0),
            };
            let w = object.w.unwrap_or(w);
            match object.shape {
                Some(Shape::Browser | Shape::Phone | Shape::Button | Shape::Input | Shape::Placeholder) => (w, h),
                _ => sized(w, h, plain_rows(text, font, inner(w))),
            }
        }
        Kind::Frame => (800.0, 500.0),
        Kind::Image => (320.0, 240.0),
        Kind::Draw => {
            let points = object.points.as_deref().and_then(crate::model::parse_points).unwrap_or_default();
            let side = |axis: usize| points.iter().map(|point| point[axis]).fold(1.0, f64::max);
            (side(0), side(1))
        }
        Kind::Connector => (1.0, 1.0),
    }
}
