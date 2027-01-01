//! Автоматическая раскладка схемы слоями: по стрелкам слева направо или сверху вниз.
//!
//! Рамка со связанными объектами раскладывается изнутри и дальше стоит в схеме одним
//! узлом. Объекты верхнего уровня без связей остаются на месте: человек положил их сам.

use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::{Rect, bounds};
use crate::model::{Arrow, Kind, Objects, tenth};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Right,
    Down,
}

const LAYER_GAP: f64 = 110.0;
const NODE_GAP: f64 = 40.0;
const FRAME_PADDING: f64 = 40.0;
/// Место под заголовок рамки.
const FRAME_HEAD: f64 = 24.0;
const SWEEPS: usize = 8;

/// Новые места. Ключ — объект, значение — его прямоугольник.
pub fn layout(objects: &Objects, only: Option<&BTreeSet<String>>, direction: Direction) -> BTreeMap<String, Rect> {
    let rects: BTreeMap<&str, Rect> = objects.iter().filter(|(id, _)| only.is_none_or(|only| only.contains(*id))).filter_map(|(id, object)| Some((id.as_str(), object.rect()?))).collect();
    // Родитель — самая тесная рамка, в которой лежит центр объекта.
    let area = |rect: Rect| rect.w * rect.h;
    let parents: BTreeMap<&str, &str> = rects
        .iter()
        .filter_map(|(id, rect)| {
            let holder = rects.iter().filter(|(frame, outer)| objects[**frame].kind == Kind::Frame && *frame != id && outer.holds(rect.center()) && area(**outer) > area(*rect));
            holder.min_by(|(_, left), (_, right)| area(**left).total_cmp(&area(**right))).map(|(frame, _)| (*id, *frame))
        })
        .collect();
    let edges: Vec<(&str, &str)> = objects
        .values()
        .filter_map(|object| {
            let mut ends = object.ends();
            let (from, to) = (ends.next()?, ends.next()?);
            let (from, _) = rects.get_key_value(from)?;
            let (to, _) = rects.get_key_value(to)?;
            Some(if object.arrow == Some(Arrow::Start) { (*to, *from) } else { (*from, *to) })
        })
        .collect();
    let mut plan = Plan { objects, rects, parents, edges, direction, whole: only.is_some(), done: BTreeMap::new() };
    plan.arrange(None);
    plan.done
}

struct Plan<'a> {
    objects: &'a Objects,
    rects: BTreeMap<&'a str, Rect>,
    parents: BTreeMap<&'a str, &'a str>,
    edges: Vec<(&'a str, &'a str)>,
    direction: Direction,
    /// Объекты названы поимённо: раскладываются и те, у кого связей нет.
    whole: bool,
    done: BTreeMap<String, Rect>,
}

impl<'a> Plan<'a> {
    /// Предок `id`, лежащий прямо в `holder`; `None` — `id` не внутри него.
    fn child_of(&self, id: &'a str, holder: Option<&str>) -> Option<&'a str> {
        let mut current = id;
        loop {
            let parent = self.parents.get(current).copied();
            if parent == holder {
                return Some(current);
            }
            current = parent?;
        }
    }

    /// Сдвинуть объект вместе со всем, что в нём лежит.
    fn shift(&mut self, id: &'a str, dx: f64, dy: f64) {
        let moved: Vec<&str> = self.rects.keys().copied().filter(|other| *other == id || self.child_of(other, Some(id)).is_some()).collect();
        for other in moved {
            let rect = self.rects.get_mut(other).expect("объект есть");
            rect.x = tenth(rect.x + dx);
            rect.y = tenth(rect.y + dy);
            self.done.insert(other.to_string(), *rect);
        }
    }

    /// Разложить содержимое рамки (`None` — доски). `false` — раскладывать нечего.
    fn arrange(&mut self, holder: Option<&'a str>) -> bool {
        let children: Vec<&str> = self.rects.keys().copied().filter(|id| self.parents.get(id).copied() == holder).collect();
        let edges: BTreeSet<(&str, &str)> = self.edges.iter().filter_map(|(from, to)| Some((self.child_of(from, holder)?, self.child_of(to, holder)?))).filter(|(from, to)| from != to).collect();
        let mut linked: BTreeSet<&str> = edges.iter().flat_map(|(from, to)| [*from, *to]).collect();
        for id in &children {
            if self.objects[*id].kind == Kind::Frame && self.arrange(Some(id)) {
                linked.insert(id);
            }
        }
        if linked.is_empty() && !(self.whole && holder.is_none()) {
            return false;
        }
        let members: Vec<&str> = children.into_iter().filter(|id| holder.is_some() || self.whole || linked.contains(id)).collect();
        let Some(before) = bounds(members.iter().map(|id| self.rects[id])) else { return false };
        let sizes: Vec<Rect> = members.iter().map(|id| self.rects[id]).collect();
        let index = |id: &str| members.iter().position(|member| *member == id).expect("узел из перечня");
        let links: Vec<(usize, usize)> = edges.iter().map(|(from, to)| (index(from), index(to))).collect();
        let places = place(&sizes, &links, self.direction);

        let origin = match holder {
            Some(frame) => [self.rects[frame].x + FRAME_PADDING, self.rects[frame].y + FRAME_PADDING + FRAME_HEAD],
            None => [before.x, before.y],
        };
        for (id, place) in members.iter().zip(&places) {
            let now = self.rects[id];
            self.shift(id, origin[0] + place[0] - now.x, origin[1] + place[1] - now.y);
        }
        if let Some(frame) = holder {
            let inner = bounds(members.iter().map(|id| self.rects[id])).expect("в рамке есть объекты");
            let rect = self.rects.get_mut(frame).expect("рамка есть");
            rect.w = tenth(inner.x + inner.w + FRAME_PADDING - rect.x);
            rect.h = tenth(inner.y + inner.h + FRAME_PADDING - rect.y);
            self.done.insert(frame.to_string(), *rect);
        }
        true
    }
}

/// Места узлов от нуля. Узлы без связей встают рядами под схемой.
fn place(sizes: &[Rect], links: &[(usize, usize)], direction: Direction) -> Vec<[f64; 2]> {
    // Дальше «вдоль» — направление стрелок, «поперёк» — внутри слоя.
    let along = |rect: Rect| if direction == Direction::Right { rect.w } else { rect.h };
    let across = |rect: Rect| if direction == Direction::Right { rect.h } else { rect.w };
    let linked: BTreeSet<usize> = links.iter().flat_map(|(from, to)| [*from, *to]).collect();
    let links = acyclic(sizes.len(), links);

    let mut layer = vec![0usize; sizes.len()];
    // Связи без циклов: самый длинный путь находится не больше чем за число узлов проходов.
    for _ in 0..sizes.len() {
        let mut moved = false;
        for (from, to) in &links {
            if layer[*to] <= layer[*from] {
                layer[*to] = layer[*from] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }

    // Длинная связь занимает место в каждом слое, через который идёт: узел на её пути не встанет.
    let mut breadth: Vec<f64> = sizes.iter().map(|rect| across(*rect)).collect();
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); layer.iter().max().map_or(0, |last| last + 1)];
    for node in &linked {
        layers[layer[*node]].push(*node);
    }
    let mut steps = Vec::new();
    for (from, to) in &links {
        let mut previous = *from;
        for level in layers.iter_mut().take(layer[*to]).skip(layer[*from] + 1) {
            let bend = breadth.len();
            breadth.push(8.0);
            level.push(bend);
            steps.push((previous, bend));
            previous = bend;
        }
        steps.push((previous, *to));
    }

    let mut neighbours: Vec<(Vec<usize>, Vec<usize>)> = vec![Default::default(); breadth.len()];
    for (from, to) in &steps {
        neighbours[*to].0.push(*from);
        neighbours[*from].1.push(*to);
    }
    let mut center = vec![0.0; breadth.len()];
    for level in &layers {
        pack(level, &breadth, &mut center, |_, at| at);
    }
    for sweep in 0..SWEEPS {
        let forward = sweep % 2 == 0;
        let order: Vec<usize> = if forward { (0..layers.len()).collect() } else { (0..layers.len()).rev().collect() };
        for level in order {
            let wanted: Vec<f64> = (0..breadth.len())
                .map(|node| {
                    let near = if forward { &neighbours[node].0 } else { &neighbours[node].1 };
                    if near.is_empty() { center[node] } else { near.iter().map(|other| center[*other]).sum::<f64>() / near.len() as f64 }
                })
                .collect();
            layers[level].sort_by(|left, right| wanted[*left].total_cmp(&wanted[*right]));
            pack(&layers[level], &breadth, &mut center, |node, _| wanted[node]);
        }
    }

    let mut places = vec![[0.0, 0.0]; sizes.len()];
    let mut offset = 0.0;
    for level in &layers {
        let nodes: Vec<usize> = level.iter().copied().filter(|node| *node < sizes.len()).collect();
        let depth = nodes.iter().map(|node| along(sizes[*node])).fold(0.0, f64::max);
        for node in nodes {
            let (main, cross) = (offset + (depth - along(sizes[node])) / 2.0, center[node] - breadth[node] / 2.0);
            places[node] = if direction == Direction::Right { [main, cross] } else { [cross, main] };
        }
        offset += depth + LAYER_GAP;
    }

    let placed = |node: usize, places: &[[f64; 2]]| Rect { x: places[node][0], y: places[node][1], ..sizes[node] };
    let graph = bounds(linked.iter().map(|node| placed(*node, &places))).unwrap_or(Rect { x: 0.0, y: 0.0, w: 0.0, h: -NODE_GAP });
    let loose: Vec<usize> = (0..sizes.len()).filter(|node| !linked.contains(node)).collect();
    let total: f64 = loose.iter().map(|node| (sizes[*node].w + NODE_GAP) * (sizes[*node].h + NODE_GAP)).sum();
    let limit = graph.w.max((total * 1.6).sqrt());
    let (mut x, mut y, mut row) = (graph.x, graph.y + graph.h + NODE_GAP, 0.0f64);
    for node in loose {
        if x > graph.x && x + sizes[node].w > graph.x + limit {
            (x, y, row) = (graph.x, y + row + NODE_GAP, 0.0);
        }
        places[node] = [x, y];
        x += sizes[node].w + NODE_GAP;
        row = row.max(sizes[node].h);
    }
    let all = bounds((0..sizes.len()).map(|node| placed(node, &places))).unwrap_or(graph);
    places.into_iter().map(|[x, y]| [x - all.x, y - all.y]).collect()
}

/// Развернуть связи, замыкающие цикл.
fn acyclic(nodes: usize, links: &[(usize, usize)]) -> Vec<(usize, usize)> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); nodes];
    let mut entered = vec![false; nodes];
    for (from, to) in links {
        next[*from].push(*to);
        entered[*to] = true;
    }
    let mut state = vec![State::New; nodes];
    let mut result = BTreeSet::new();
    // Обход без рекурсии: схема может быть цепочкой в тысячи узлов. Начала схемы идут первыми.
    let starts = (0..nodes).filter(|node| !entered[*node]).chain((0..nodes).filter(|node| entered[*node]));
    for start in starts {
        if state[start] != State::New {
            continue;
        }
        state[start] = State::Open;
        let mut stack = vec![(start, 0)];
        while let Some((node, step)) = stack.last_mut() {
            let node = *node;
            let Some(to) = next[node].get(*step).copied() else {
                state[node] = State::Done;
                stack.pop();
                continue;
            };
            *step += 1;
            result.insert(if state[to] == State::Open { (to, node) } else { (node, to) });
            if state[to] == State::New {
                state[to] = State::Open;
                stack.push((to, 0));
            }
        }
    }
    result.into_iter().collect()
}

/// Расставить узлы слоя в заданном порядке как можно ближе к желаемым местам, без наложений.
fn pack(level: &[usize], breadth: &[f64], center: &mut [f64], wanted: impl Fn(usize, f64) -> f64) {
    // Соседние узлы, которым тесно, сливаются в блок и стоят вокруг своего среднего.
    struct Block {
        start: f64,
        length: f64,
        nodes: Vec<usize>,
        sum: f64,
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut at = 0.0;
    for node in level {
        let half = breadth[*node] / 2.0;
        let start = wanted(*node, at + half) - half;
        at += breadth[*node] + NODE_GAP;
        let mut block = Block { start, length: breadth[*node], nodes: vec![*node], sum: start };
        while let Some(last) = blocks.pop_if(|last| last.start + last.length + NODE_GAP > block.start) {
            let shift = last.length + NODE_GAP;
            let sum = last.sum + block.sum - shift * block.nodes.len() as f64;
            let nodes: Vec<usize> = last.nodes.into_iter().chain(block.nodes).collect();
            block = Block { start: sum / nodes.len() as f64, length: shift + block.length, sum, nodes };
        }
        blocks.push(block);
    }
    for block in blocks {
        let mut at = block.start;
        for node in block.nodes {
            center[node] = at + breadth[node] / 2.0;
            at += breadth[node] + NODE_GAP;
        }
    }
}
