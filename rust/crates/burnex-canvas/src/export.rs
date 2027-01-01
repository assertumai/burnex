//! Доска картинкой: SVG и, через `resvg`, PNG.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use resvg::{tiny_skia, usvg};

use crate::geometry::{Rect, arrow_head, arrow_tips, bounds, connector_route, label_point, paint_order};
use crate::model::{Color, Kind, Object, Objects, Shape, parse_points};
use crate::palette::{Base, Theme, Tone, base, tone};
use crate::text::{LINE_HEIGHT, PADDING, Row, Style, markdown_rows, plain_rows, width};

const MARGIN: f64 = 40.0;
/// Больше этого картинка не бывает: крупнее её не рассмотрит ни модель, ни человек.
pub const MAX_PIXELS: f64 = 4096.0;
const FONTS: &str = "IBM Plex Sans, Helvetica Neue, Helvetica, Arial, sans-serif";
const MONO: &str = "IBM Plex Mono, Menlo, Consolas, monospace";

/// Картинка изображения доски: имя файла — содержимое и вид.
pub type Images<'a> = dyn Fn(&str) -> Option<(Vec<u8>, &'static str)> + 'a;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for sign in text.chars() {
        match sign {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Управляющие знаки в XML недопустимы.
            sign if sign < ' ' && sign != '\n' && sign != '\t' => {}
            sign => out.push(sign),
        }
    }
    out
}

/// Что показать: объекты внутри `area` или из `only`. Соединитель виден вместе с обоими концами.
pub fn select(objects: &Objects, only: Option<&BTreeSet<String>>, area: Option<Rect>) -> Objects {
    let chosen = |id: &str, object: &Object| only.is_none_or(|only| only.contains(id)) && area.is_none_or(|area| object.rect().is_some_and(|rect| rect.meets(area)));
    let mut picked: Objects = objects.iter().filter(|(id, object)| object.kind != Kind::Connector && chosen(id, object)).map(|(id, object)| (id.clone(), object.clone())).collect();
    for (id, object) in objects.iter().filter(|(_, object)| object.kind == Kind::Connector) {
        let attached = object.ends().count() > 0 && object.ends().all(|end| picked.contains_key(end));
        let loose = only.is_none() && area.is_none();
        if attached || loose || only.is_some_and(|only| only.contains(id)) {
            picked.insert(id.clone(), object.clone());
        }
    }
    picked
}

/// Место доски, занятое объектами.
pub fn extent(all: &Objects, shown: &Objects) -> Option<Rect> {
    let boxes = shown.values().filter_map(|object| match object.kind {
        Kind::Connector => bounds(connector_route(all, object)?.points.into_iter().map(|[x, y]| Rect { x, y, w: 0.0, h: 0.0 })),
        _ => object.rect(),
    });
    bounds(boxes)
}

/// Строки текста; `middle` — по центру. Что не помещается в `height`, обрезается по строке.
fn rows(out: &mut String, rows: &[Row], at: [f64; 2], size: [f64; 2], middle: bool, color: &str) {
    let mut y = at[1];
    for row in rows {
        if y > at[1] && y + row.height() > at[1] + size[1] + 1.0 {
            let _ = write!(out, r#"<text x="{}" y="{}" font-size="13" fill="{color}">…</text>"#, at[0], y + 10.0);
            return;
        }
        y += row.gap;
        let baseline = y + row.font * (LINE_HEIGHT + 0.72) / 2.0;
        if row.rule {
            let _ = write!(out, r#"<line x1="{}" y1="{baseline}" x2="{}" y2="{baseline}" stroke="{color}" stroke-opacity="0.3"/>"#, at[0], at[0] + size[0]);
        } else if row.runs.iter().any(|run| !run.text.trim().is_empty()) {
            let (x, anchor) = if middle { (at[0] + size[0] / 2.0, "middle") } else { (at[0] + row.indent, "start") };
            let _ = write!(out, r#"<text x="{x}" y="{baseline}" font-size="{}" text-anchor="{anchor}" fill="{color}" xml:space="preserve">"#, row.font);
            let last = row.runs.len() - 1;
            for (index, run) in row.runs.iter().enumerate() {
                let Style { bold, italic, mono } = run.style;
                let text = if index == last { run.text.trim_end() } else { &run.text };
                let _ = write!(out, "<tspan{}{}{}>{}</tspan>", if bold { r#" font-weight="bold""# } else { "" }, if italic { r#" font-style="italic""# } else { "" }, if mono { format!(r#" font-family="{MONO}""#) } else { String::new() }, escape(text));
            }
            out.push_str("</text>");
        }
        y += row.font * LINE_HEIGHT;
    }
}

/// Текст по центру прямоугольника.
fn centered(out: &mut String, text: &str, font: f64, rect: Rect, color: &str) {
    if text.is_empty() {
        return;
    }
    let size = [(rect.w - PADDING * 2.0).max(font), (rect.h - 4.0).max(font)];
    let lines = plain_rows(text, font, size[0]);
    let height = lines.iter().map(Row::height).sum::<f64>().min(size[1]);
    rows(out, &lines, [rect.x + (rect.w - size[0]) / 2.0, rect.y + (rect.h - height) / 2.0], [size[0], size[1]], true, color);
}

fn shape(out: &mut String, object: &Object, rect: Rect, fill: &str, line: &str, base: &Base) {
    let Rect { x, y, w, h } = rect;
    let paint = format!(r#"fill="{fill}" stroke="{line}" stroke-width="1.5""#);
    let boxed = |out: &mut String, radius: f64| {
        let _ = write!(out, r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}" {paint}/>"#);
    };
    let polygon = |out: &mut String, points: &[[f64; 2]]| {
        let points: Vec<String> = points.iter().map(|[x, y]| format!("{x},{y}")).collect();
        let _ = write!(out, r#"<polygon points="{}" {paint}/>"#, points.join(" "));
    };
    let mut label = rect;
    match object.shape.unwrap_or(Shape::Rect) {
        Shape::Rect => boxed(out, 3.0),
        Shape::Rounded => boxed(out, 14.0),
        Shape::Ellipse => {
            let _ = write!(out, r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}" {paint}/>"#, x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        }
        Shape::Diamond => polygon(out, &[[x + w / 2.0, y], [x + w, y + h / 2.0], [x + w / 2.0, y + h], [x, y + h / 2.0]]),
        Shape::Hexagon => {
            let cut = (w / 5.0).min(h / 2.0);
            polygon(out, &[[x + cut, y], [x + w - cut, y], [x + w, y + h / 2.0], [x + w - cut, y + h], [x + cut, y + h], [x, y + h / 2.0]]);
        }
        Shape::Cylinder => {
            let (rx, ry) = (w / 2.0, (h / 8.0).min(14.0));
            let (top, bottom, right) = (y + ry, y + h - ry, x + w);
            let _ = write!(out, r#"<path d="M{x} {top}V{bottom}A{rx} {ry} 0 0 0 {right} {bottom}V{top}" {paint}/><ellipse cx="{}" cy="{top}" rx="{rx}" ry="{ry}" {paint}/>"#, x + rx);
            label = Rect { y: y + ry * 2.0, h: (h - ry * 2.0).max(1.0), ..rect };
        }
        Shape::Browser => {
            boxed(out, 8.0);
            let _ = write!(out, r#"<path d="M{x} {0}H{1}" stroke="{line}" stroke-width="1.5"/>"#, y + 30.0, x + w);
            for dot in 0..3 {
                let _ = write!(out, r#"<circle cx="{}" cy="{}" r="4" fill="{line}"/>"#, x + 16.0 + f64::from(dot) * 14.0, y + 15.0);
            }
            label = Rect { x: x + 50.0, y, w: (w - 60.0).max(1.0), h: 30.0 };
        }
        Shape::Phone => {
            boxed(out, 28.0);
            let _ = write!(out, r#"<path d="M{} {2}H{}" stroke="{line}" stroke-width="4" stroke-linecap="round"/>"#, x + w / 2.0 - 24.0, x + w / 2.0 + 24.0, y + 14.0);
            label = Rect { y: y + 22.0, h: 26.0, ..rect };
        }
        Shape::Button => {
            let _ = write!(out, r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="8" fill="{line}"/>"#);
            return centered(out, object.text(), object.font(), rect, base.card);
        }
        Shape::Input => {
            let _ = write!(out, r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="{}" stroke="{line}" stroke-width="1.5"/>"#, base.card);
            let lines = plain_rows(object.text(), object.font(), (w - 20.0).max(1.0));
            return rows(out, &lines[..1], [x + 10.0, y + (h - lines[0].height()) / 2.0], [w - 20.0, h], false, base.muted);
        }
        Shape::Placeholder => {
            boxed(out, 3.0);
            let _ = write!(out, r#"<path d="M{x} {y}L{0} {1}M{0} {y}L{x} {1}" stroke="{line}" stroke-opacity="0.4"/>"#, x + w, y + h);
        }
    }
    centered(out, object.text(), object.font(), label, base.ink);
}

fn connector(out: &mut String, all: &Objects, object: &Object, line: &str, base: &Base) {
    let Some(route) = connector_route(all, object) else { return };
    let points = &route.points;
    let mut path = format!("M{} {}", points[0][0], points[0][1]);
    if route.curve {
        let _ = write!(path, "C{} {} {} {} {} {}", points[1][0], points[1][1], points[2][0], points[2][1], points[3][0], points[3][1]);
    } else {
        for [x, y] in &points[1..] {
            let _ = write!(path, "L{x} {y}");
        }
    }
    let _ = write!(out, r#"<path d="{path}" fill="none" stroke="{line}" stroke-width="2" stroke-linejoin="round"{}/>"#, if object.dash == Some(true) { r#" stroke-dasharray="7 6""# } else { "" });
    for tip in arrow_tips(&route, object.arrow.unwrap_or_default()) {
        let [a, b, c] = arrow_head(tip);
        let _ = write!(out, r#"<polygon points="{},{} {},{} {},{}" fill="{line}"/>"#, a[0], a[1], b[0], b[1], c[0], c[1]);
    }
    if !object.text().is_empty() {
        let lines = plain_rows(object.text(), 13.0, 200.0);
        let wide = lines.iter().map(|row| row.runs.iter().map(|run| width(&run.text, 13.0, run.style)).sum::<f64>()).fold(0.0, f64::max) + 10.0;
        let tall = lines.iter().map(Row::height).sum::<f64>();
        let [x, y] = label_point(&route);
        let _ = write!(out, r#"<rect x="{}" y="{}" width="{wide}" height="{tall}" rx="4" fill="{}"/>"#, x - wide / 2.0, y - tall / 2.0, base.background);
        rows(out, &lines, [x - wide / 2.0, y - tall / 2.0], [wide, tall], true, base.ink);
    }
}

/// Доска в SVG. `all` нужен соединителям: их концы могут быть вне показанного.
pub fn svg(all: &Objects, shown: &Objects, theme: Theme, images: &Images) -> String {
    let base = base(theme);
    let view = extent(all, shown).unwrap_or(Rect { x: 0.0, y: 0.0, w: 200.0, h: 100.0 }).grown(MARGIN);
    let mut out = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {w} {h}" width="{w}" height="{h}" font-family="{FONTS}"><rect x="{0}" y="{1}" width="{w}" height="{h}" fill="{2}"/>"#, view.x, view.y, base.background, w = view.w, h = view.h);
    for (id, object) in paint_order(shown) {
        let _ = write!(out, r#"<g id="{}">"#, escape(id));
        let Tone { fill, line } = object.color.map_or(Tone { fill: base.card, line: base.muted }, |color| tone(color, theme));
        match (object.kind, object.rect()) {
            (Kind::Connector, _) => connector(&mut out, all, object, line, &base),
            (_, None) => {}
            (Kind::Sticky, Some(rect)) => {
                let Tone { fill, line } = tone(object.color.unwrap_or(Color::Yellow), theme);
                let _ = write!(out, r#"<rect x="{}" y="{}" width="{}" height="{}" rx="4" fill="{fill}" stroke="{line}" stroke-opacity="0.35"/>"#, rect.x, rect.y, rect.w, rect.h);
                centered(&mut out, object.text(), object.font(), rect, base.ink);
            }
            (Kind::Text, Some(rect)) => rows(&mut out, &plain_rows(object.text(), object.font(), (rect.w - 8.0).max(1.0)), [rect.x + 4.0, rect.y + 4.0], [rect.w - 8.0, rect.h], false, if object.color.is_some() { line } else { base.ink }),
            (Kind::Doc, Some(rect)) => {
                let _ = write!(out, r#"<rect x="{}" y="{}" width="{}" height="{}" rx="8" fill="{}" stroke="{}"/>"#, rect.x, rect.y, rect.w, rect.h, base.card, if object.color.is_some() { line } else { base.border });
                let inner = (rect.w - PADDING * 2.0).max(1.0);
                rows(&mut out, &markdown_rows(object.text(), inner), [rect.x + PADDING, rect.y + PADDING], [inner, rect.h - PADDING * 2.0], false, base.ink);
            }
            (Kind::Shape, Some(rect)) => shape(&mut out, object, rect, fill, line, &base),
            (Kind::Frame, Some(rect)) => {
                let _ = write!(out, r#"<rect x="{}" y="{}" width="{}" height="{}" rx="10" fill="{fill}" fill-opacity="0.45" stroke="{line}" stroke-opacity="0.6" stroke-width="1.5"/>"#, rect.x, rect.y, rect.w, rect.h);
                let bold = Style { bold: true, ..Style::default() };
                let title: Vec<Row> = plain_rows(object.text(), 15.0, (rect.w - 28.0).max(15.0)).into_iter().take(1).map(|mut row| {
                    row.runs.iter_mut().for_each(|run| run.style = bold);
                    row
                }).collect();
                rows(&mut out, &title, [rect.x + 14.0, rect.y + 10.0], [rect.w - 28.0, 24.0], false, line);
            }
            (Kind::Image, Some(rect)) => match object.src.as_deref().and_then(images) {
                Some((bytes, mime)) => {
                    let _ = write!(out, r#"<image x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none" href="data:{mime};base64,{}"/>"#, rect.x, rect.y, rect.w, rect.h, base64::engine::general_purpose::STANDARD.encode(bytes));
                }
                None => shape(&mut out, &Object { shape: Some(Shape::Placeholder), ..object.clone() }, rect, fill, line, &base),
            },
            (Kind::Draw, Some(rect)) => {
                let points = object.points.as_deref().and_then(parse_points).unwrap_or_default();
                let path: Vec<String> = points.iter().enumerate().map(|(index, [x, y])| format!("{}{} {}", if index == 0 { "M" } else { "L" }, rect.x + x, rect.y + y)).collect();
                // Точка без линии видна только с закруглённым концом и отрезком нулевой длины.
                let dot = if points.len() == 1 { "h0.01" } else { "" };
                let _ = write!(out, r#"<path d="{}{dot}" fill="none" stroke="{}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/>"#, path.concat(), if object.color.is_some() { line } else { base.ink }, object.stroke.unwrap_or(3.0));
            }
        }
        out.push_str("</g>");
    }
    out.push_str("</svg>\n");
    out
}

/// Шрифты системы читаются один раз на процесс, когда впервые понадобились.
static FONTS_OF_SYSTEM: LazyLock<usvg::FontdbResolver> = LazyLock::new(|| {
    usvg::FontdbResolver::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let known = |names: &[&str]| names.iter().find(|name| fonts.faces().any(|face| face.families.iter().any(|(family, _)| family == *name))).map(|name| name.to_string());
        let sans = known(&["Helvetica Neue", "Arial", "Helvetica", "Liberation Sans", "DejaVu Sans", "Noto Sans"]).or_else(|| fonts.faces().next().and_then(|face| face.families.first().map(|(family, _)| family.clone())));
        let mono = known(&["Menlo", "Consolas", "Liberation Mono", "DejaVu Sans Mono", "Noto Sans Mono"]);
        if let Some(family) = &sans {
            fonts.set_sans_serif_family(family);
            // Последняя замена, когда ни один названный шрифт не нашёлся.
            fonts.set_serif_family(family);
        }
        if let Some(family) = mono.or(sans) {
            fonts.set_monospace_family(family);
        }
        fonts
    })
});

pub fn png(svg: &str, scale: f64) -> Result<Vec<u8>> {
    let resolvers = usvg::Resolvers { font: &*FONTS_OF_SYSTEM, ..usvg::Resolvers::default() };
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &resolvers).context("SVG доски не разобран")?;
    let size = tree.size();
    let longest = f64::from(size.width().max(size.height()));
    let scale = scale.min(MAX_PIXELS / longest) as f32;
    let side = |length: f32| ((length * scale).ceil() as u32).max(1);
    let mut picture = tiny_skia::Pixmap::new(side(size.width()), side(size.height())).ok_or_else(|| anyhow!("картинка такого размера не создаётся"))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut picture.as_mut());
    picture.encode_png().context("PNG не записан")
}
