//! Граф работ пайплайна: зависимости, порядок исполнения, циклы и цели петель.
//! Правила те же, что в `src/parts/pipeline/domain/graph.ts`.

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};

/// От чего зависит работа.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Needs {
    /// `needs: all` — завершающая работа: идёт после всех основных.
    All(AllMarker),
    Jobs(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllMarker {
    All,
}

/// Работа в графе: имя и зависимости.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JobNode {
    pub id: String,
    pub needs: Needs,
}

#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// Основные работы в порядке объявления.
    pub main: Vec<String>,
    /// Завершающие работы (`needs: all`) в порядке объявления.
    pub terminal: Vec<String>,
    /// Прямые зависимости; незнакомые имена отброшены.
    pub dependencies: IndexMap<String, Vec<String>>,
    /// Кто зависит от работы напрямую.
    pub dependents: IndexMap<String, Vec<String>>,
    /// Все работы выше по графу, прямые и через другие.
    pub upstream: IndexMap<String, IndexSet<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    UnknownDependency,
    Cycle,
    Unreachable,
    RedundantDependency,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphProblem {
    pub kind: ProblemKind,
    pub job: String,
    pub detail: Vec<String>,
}

fn find_cycles(jobs: &[String], dependencies: &IndexMap<String, Vec<String>>) -> Vec<Vec<String>> {
    struct Walk<'a> {
        dependencies: &'a IndexMap<String, Vec<String>>,
        /// `false` — работа на пути обхода, `true` — пройдена.
        done: IndexMap<&'a str, bool>,
        stack: Vec<&'a str>,
        cycles: Vec<Vec<String>>,
    }
    fn visit<'a>(walk: &mut Walk<'a>, id: &'a str) {
        match walk.done.get(id) {
            Some(true) => return,
            Some(false) => {
                let start = walk.stack.iter().position(|item| *item == id).unwrap_or(0);
                walk.cycles.push(walk.stack[start..].iter().map(|item| item.to_string()).collect());
                return;
            }
            None => {}
        }
        walk.done.insert(id, false);
        walk.stack.push(id);
        for dependency in walk.dependencies.get(id).into_iter().flatten() {
            visit(walk, dependency);
        }
        walk.stack.pop();
        walk.done.insert(id, true);
    }
    let mut walk = Walk { dependencies, done: IndexMap::new(), stack: Vec::new(), cycles: Vec::new() };
    for id in jobs {
        visit(&mut walk, id);
    }
    walk.cycles
}

fn compute_upstream(jobs: &[JobNode], dependencies: &IndexMap<String, Vec<String>>, in_cycle: &IndexSet<String>) -> IndexMap<String, IndexSet<String>> {
    fn collect(id: &str, seen: &mut Vec<String>, upstream: &mut IndexMap<String, IndexSet<String>>, dependencies: &IndexMap<String, Vec<String>>, in_cycle: &IndexSet<String>) -> IndexSet<String> {
        if let Some(cached) = upstream.get(id) {
            return cached.clone();
        }
        if seen.iter().any(|item| item == id) {
            return IndexSet::new();
        }
        seen.push(id.to_string());
        let mut above = IndexSet::new();
        for dependency in dependencies.get(id).into_iter().flatten() {
            above.insert(dependency.clone());
            if !in_cycle.contains(dependency) {
                above.extend(collect(dependency, seen, upstream, dependencies, in_cycle));
            }
        }
        seen.pop();
        upstream.insert(id.to_string(), above.clone());
        above
    }
    let mut upstream = IndexMap::new();
    for job in jobs {
        collect(&job.id, &mut Vec::new(), &mut upstream, dependencies, in_cycle);
    }
    upstream
}

/// Построить граф и назвать его изъяны: незнакомая зависимость, цикл, работа
/// за циклом, лишняя зависимость (уже достижимая через другую).
pub fn build_graph(jobs: &[JobNode]) -> (Graph, Vec<GraphProblem>) {
    let known: IndexSet<&str> = jobs.iter().map(|job| job.id.as_str()).collect();
    let ids = |terminal: bool| jobs.iter().filter(|job| matches!(job.needs, Needs::All(_)) == terminal).map(|job| job.id.clone()).collect::<Vec<_>>();
    let (main, terminal) = (ids(false), ids(true));
    let mut problems = Vec::new();
    let mut dependencies: IndexMap<String, Vec<String>> = IndexMap::new();
    for job in jobs {
        let direct = match &job.needs {
            Needs::All(_) => main.clone(),
            Needs::Jobs(needs) => {
                let unknown: Vec<String> = needs.iter().filter(|id| !known.contains(id.as_str())).cloned().collect();
                if !unknown.is_empty() {
                    problems.push(GraphProblem { kind: ProblemKind::UnknownDependency, job: job.id.clone(), detail: unknown });
                }
                needs.iter().filter(|id| known.contains(id.as_str())).cloned().collect()
            }
        };
        dependencies.insert(job.id.clone(), direct);
    }

    let cycles = find_cycles(&main, &dependencies);
    let in_cycle: IndexSet<String> = cycles.iter().flatten().cloned().collect();
    problems.extend(cycles.into_iter().map(|cycle| GraphProblem { kind: ProblemKind::Cycle, job: cycle.first().cloned().unwrap_or_default(), detail: cycle }));

    let upstream = compute_upstream(jobs, &dependencies, &in_cycle);
    for id in main.iter().filter(|id| !in_cycle.contains(*id)) {
        let mut blocked: Vec<String> = upstream.get(id).into_iter().flatten().filter(|above| in_cycle.contains(*above)).cloned().collect();
        if !blocked.is_empty() {
            blocked.sort();
            problems.push(GraphProblem { kind: ProblemKind::Unreachable, job: id.clone(), detail: blocked });
        }
    }
    for id in &main {
        let direct = dependencies.get(id).map(Vec::as_slice).unwrap_or_default();
        let reachable_through_other = |candidate: &String| direct.iter().any(|other| other != candidate && upstream.get(other).is_some_and(|above| above.contains(candidate)));
        let redundant: IndexSet<String> = direct.iter().filter(|candidate| reachable_through_other(candidate)).cloned().collect();
        if !redundant.is_empty() {
            problems.push(GraphProblem { kind: ProblemKind::RedundantDependency, job: id.clone(), detail: redundant.into_iter().collect() });
        }
    }

    let mut dependents: IndexMap<String, Vec<String>> = jobs.iter().map(|job| (job.id.clone(), Vec::new())).collect();
    for id in &main {
        for dependency in dependencies.get(id).into_iter().flatten() {
            if let Some(list) = dependents.get_mut(dependency) {
                list.push(id.clone());
            }
        }
    }
    (Graph { main, terminal, dependencies, dependents, upstream }, problems)
}

/// Порядок исполнения: основные работы по готовности зависимостей в порядке
/// объявления, затем завершающие. Работы, до которых очередь не дошла (цикл),
/// идут в конце, чтобы порядок оставался полным.
pub fn execution_order(graph: &Graph) -> Vec<String> {
    let mut order: IndexSet<String> = IndexSet::new();
    for jobs in [&graph.main, &graph.terminal] {
        while let Some(next) = jobs.iter().find(|id| !order.contains(*id) && graph.dependencies.get(*id).into_iter().flatten().all(|dependency| order.contains(dependency))) {
            order.insert(next.clone());
        }
    }
    let mut order: Vec<String> = order.into_iter().collect();
    let settled = order.len();
    for id in graph.main.iter().chain(&graph.terminal) {
        if !order[..settled].contains(id) {
            order.push(id.clone());
        }
    }
    order
}

/// Петля, в которую входит работа.
pub fn loop_of<'a>(loops: &'a [Vec<String>], job: &str) -> Option<&'a Vec<String>> {
    loops.iter().find(|members| members.iter().any(|member| member == job))
}

/// Работы петли в порядке исполнения.
pub fn loop_members_in_order(graph: &Graph, members: &[String]) -> Vec<String> {
    execution_order(graph).into_iter().filter(|id| members.contains(id)).collect()
}

/// Работы, с которых петля начинается: ни одна их зависимость в петлю не входит.
pub fn loop_entry_points(graph: &Graph, members: &[String]) -> Vec<String> {
    loop_members_in_order(graph, members).into_iter().filter(|id| !graph.dependencies.get(id).into_iter().flatten().any(|dependency| members.contains(dependency))).collect()
}

/// Работа, чьё дерево петля отдаёт наружу: последняя по порядку из тех, у кого дерево есть.
pub fn loop_exit(graph: &Graph, members: &[String], has_tree: impl Fn(&str) -> bool) -> Option<String> {
    loop_members_in_order(graph, members).into_iter().rev().find(|id| has_tree(id))
}
