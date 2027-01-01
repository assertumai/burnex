//! Векторы, снятые эталоном (`dist/src/parts/pipeline/domain/backlog`) для
//! функций, до которых команда `backlog` не доходит: блок пункта для коммита
//! сведения, хвост чужого вывода, разбор момента взятия.

use burnex_backlog::edit::with_own_block;
use burnex_backlog::file::{one_line, tail_line};
use burnex_backlog::select::parse_moment;

fn item(slug: &str, status: &str, extra: &str) -> String {
    format!("## {slug}\n\nstatus: {status}\ntitle: T {slug}\nwhy: W\ndone_when: D\n{extra}\n")
}

#[test]
fn own_block_replaces_only_one_item() {
    let tip = format!("# Очередь\n\n{}{}\n{}", item("a", "todo", ""), item("b", "todo", "group: g"), item("c", "done", ""));
    let live = format!("{}{}{}", item("a", "in_progress", "claimed_by: run:x"), item("b", "failed", "reason: r\n\n"), item("new", "done", ""));
    let head = "# Очередь\n\n";
    let c = "## c\n\nstatus: done\ntitle: T c\nwhy: W\ndone_when: D\n\n";
    assert_eq!(
        with_own_block(&tip, &live, "a").unwrap(),
        format!("{head}## a\n\nstatus: in_progress\ntitle: T a\nwhy: W\ndone_when: D\nclaimed_by: run:x\n\n## b\n\nstatus: todo\ntitle: T b\nwhy: W\ndone_when: D\ngroup: g\n\n{c}")
    );
    assert_eq!(
        with_own_block(&tip, &live, "b").unwrap(),
        format!("{head}## a\n\nstatus: todo\ntitle: T a\nwhy: W\ndone_when: D\n\n## b\n\nstatus: failed\ntitle: T b\nwhy: W\ndone_when: D\nreason: r\n\n{c}")
    );
    // Пункта нет в вершине — блок дописывается в конец.
    assert_eq!(with_own_block(&tip, &live, "new").unwrap(), format!("{}\n\n## new\n\nstatus: done\ntitle: T new\nwhy: W\ndone_when: D\n", tip.trim_end_matches('\n')));
    assert_eq!(with_own_block("без перевода строки", &live, "new").unwrap(), "без перевода строки\n\n## new\n\nstatus: done\ntitle: T new\nwhy: W\ndone_when: D\n");
    assert_eq!(with_own_block(&tip, &live, "c").unwrap_err().message, "пункт «c» в живом файле очереди не найден");
}

#[test]
fn tail_keeps_the_end_of_foreign_output() {
    for (value, limit, expected) in [("a\n b\tc", 10, "a b c"), ("один два три четыре", 8, "… четыре"), ("abc", 1, ""), ("abc😀def", 4, "…def"), ("abc😀def", 3, "…ef"), ("  ", 5, "")] {
        assert_eq!(tail_line(value, limit), expected, "{value} {limit}");
    }
    assert_eq!(one_line(" первая\n\nвторая\t третья "), "первая вторая третья");
}

#[test]
fn moment_is_read_in_iso_forms() {
    // Значения — `Date.parse` тех же строк.
    assert_eq!(parse_moment("2020-01-01T00:00:00.000Z"), Some(1_577_836_800_000));
    assert_eq!(parse_moment("2020-01-01"), Some(1_577_836_800_000));
    assert_eq!(parse_moment("2020-01-01T03:00:00+03:00"), Some(1_577_836_800_000));
    assert_eq!(parse_moment("2019-12-31T19:30-04:30"), Some(1_577_836_800_000));
    assert_eq!(parse_moment("2024-02-29T23:59:59.999Z"), Some(1_709_251_199_999));
    assert_eq!(parse_moment("2020-01-01 00:00:00Z"), Some(1_577_836_800_000));
    // Без пояса время местное: от UTC оно отстоит не дальше суток.
    assert!(parse_moment("2020-01-01T00:00:00").is_some_and(|moment| (moment - 1_577_836_800_000).abs() < 86_400_000));
    for unsupported in ["2023-02-29", "1 января 2020", "2020-01-01T24:00:00Z", "2020-1-1", ""] {
        assert_eq!(parse_moment(unsupported), None, "{unsupported}");
    }
}
