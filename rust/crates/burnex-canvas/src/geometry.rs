//! Геометрия, общая для экрана и выгрузки: `ui/src/canvas/geometry.ts` считает то же,
//! обе стороны сверяют примеры `rust/vectors/canvas.json`.

use crate::model::{Arrow, End, Kind, Line, Object, Objects, Shape};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub type Point = [f64; 2];

impl Rect {
    pub fn center(self) -> Point {
        [self.x + self.w / 2.0, self.y + self.h / 2.0]
    }

    pub fn holds(self, [x, y]: Point) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    pub fn meets(self, other: Rect) -> bool {
        self.x <= other.x + other.w && other.x <= self.x + self.w && self.y <= other.y + other.h && other.y <= self.y + self.h
    }

    pub fn grown(self, by: f64) -> Rect {
        Rect { x: self.x - by, y: self.y - by, w: self.w + by * 2.0, h: self.h + by * 2.0 }
    }
}

pub fn bounds(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(|all, rect| {
        let (x, y) = (all.x.min(rect.x), all.y.min(rect.y));
        Rect { x, y, w: (all.x + all.w).max(rect.x + rect.w) - x, h: (all.y + all.h).max(rect.y + rect.h) - y }
    })
}

/// Линия соединителя: ломаная либо, при `curve`, кубическая кривая по четырём точкам.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub points: Vec<Point>,
    pub curve: bool,
}

/// Где прямая из центра фигуры к точке `to` выходит за её край.
fn edge(rect: Rect, shape: Option<Shape>, to: Point) -> Point {
    let [cx, cy] = rect.center();
    let (dx, dy, hw, hh) = (to[0] - cx, to[1] - cy, rect.w / 2.0, rect.h / 2.0);
    if hw == 0.0 || hh == 0.0 || (dx == 0.0 && dy == 0.0) {
        return [cx, cy];
    }
    let (across, down) = ((dx / hw).abs(), (dy / hh).abs());
    let reach = match shape {
        Some(Shape::Ellipse) => 1.0 / across.hypot(down),
        Some(Shape::Diamond) => 1.0 / (across + down),
        _ => 1.0 / across.max(down),
    };
    let reach = reach.min(1.0);
    [cx + dx * reach, cy + dy * reach]
}

pub fn route(from: (Rect, Option<Shape>), to: (Rect, Option<Shape>), line: Line) -> Route {
    let (a, b) = (from.0.center(), to.0.center());
    if line == Line::Straight {
        return Route { points: vec![edge(from.0, from.1, b), edge(to.0, to.1, a)], curve: false };
    }
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let sideways = dx.abs() - (from.0.w + to.0.w) / 2.0 >= dy.abs() - (from.0.h + to.0.h) / 2.0;
    let sign = |value: f64| if value < 0.0 { -1.0 } else { 1.0 };
    let (start, end, middle) = if sideways {
        let start = [a[0] + sign(dx) * from.0.w / 2.0, a[1]];
        let end = [b[0] - sign(dx) * to.0.w / 2.0, b[1]];
        let x = (start[0] + end[0]) / 2.0;
        (start, end, [[x, start[1]], [x, end[1]]])
    } else {
        let start = [a[0], a[1] + sign(dy) * from.0.h / 2.0];
        let end = [b[0], b[1] - sign(dy) * to.0.h / 2.0];
        let y = (start[1] + end[1]) / 2.0;
        (start, end, [[start[0], y], [end[0], y]])
    };
    let level = if sideways { start[1] == end[1] } else { start[0] == end[0] };
    if level { Route { points: vec![start, end], curve: false } } else { Route { points: vec![start, middle[0], middle[1], end], curve: line == Line::Curve } }
}

fn end_of(objects: &Objects, end: Option<&End>) -> Option<(Rect, Option<Shape>)> {
    match end? {
        End::Point([x, y]) => Some((Rect { x: *x, y: *y, w: 0.0, h: 0.0 }, None)),
        End::Object(id) => objects.get(id).and_then(|object| Some((object.rect()?, object.shape))),
    }
}

/// Линия соединителя по нынешним местам его концов. `None` — конца на доске нет.
pub fn connector_route(objects: &Objects, connector: &Object) -> Option<Route> {
    Some(route(end_of(objects, connector.from.as_ref())?, end_of(objects, connector.to.as_ref())?, connector.line.unwrap_or_default()))
}

/// Место подписи: середина линии.
pub fn label_point(route: &Route) -> Point {
    let (first, last) = (route.points[0], route.points[route.points.len() - 1]);
    [(first[0] + last[0]) / 2.0, (first[1] + last[1]) / 2.0]
}

/// Наконечники: остриё и точка, откуда линия к нему приходит.
pub fn arrow_tips(route: &Route, arrow: Arrow) -> Vec<(Point, Point)> {
    let last = route.points.len() - 1;
    let end = (route.points[last], route.points[last - 1]);
    let start = (route.points[0], route.points[1]);
    match arrow {
        Arrow::None => vec![],
        Arrow::End => vec![end],
        Arrow::Start => vec![start],
        Arrow::Both => vec![start, end],
    }
}

/// Треугольник наконечника.
pub fn arrow_head((tip, from): (Point, Point)) -> [Point; 3] {
    const LENGTH: f64 = 11.0;
    const HALF: f64 = 5.0;
    let (dx, dy) = (tip[0] - from[0], tip[1] - from[1]);
    let length = dx.hypot(dy).max(f64::MIN_POSITIVE);
    let (ux, uy) = (dx / length, dy / length);
    let base = [tip[0] - ux * LENGTH, tip[1] - uy * LENGTH];
    [tip, [base[0] - uy * HALF, base[1] + ux * HALF], [base[0] + uy * HALF, base[1] - ux * HALF]]
}

/// Порядок отрисовки: рамки (вложенная поверх внешней), затем остальное по `z` и `id`.
pub fn paint_order(objects: &Objects) -> Vec<(&String, &Object)> {
    let mut order: Vec<_> = objects.iter().collect();
    let area = |object: &Object| if object.kind == Kind::Frame { -object.rect().map_or(0.0, |rect| rect.w * rect.h) as i64 } else { 0 };
    order.sort_by_key(|(_, object)| (object.kind != Kind::Frame, object.z.unwrap_or(0), area(object)));
    order
}
