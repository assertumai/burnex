//! Замеры этапа 1: гипотезы 2 (скорость сборки) и 10 (цена песочницы) на
//! пакете `hello`. Прав и подключений здесь нет, они в `kernel.rs`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wasmtime::component::{Component, Linker, ResourceTable, bindgen};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

bindgen!({ path: "../packages/hello/wit", world: "burnex-package" });

struct State {
    ctx: WasiCtx,
    table: ResourceTable,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.ctx, table: &mut self.table }
    }
}

/// Один загруженный пакет: свой Store, значит своя память и свои права.
struct Loaded {
    store: Store<State>,
    package: BurnexPackage,
}

impl Loaded {
    fn call(&mut self, input: &str) -> Result<String> {
        Ok(self.package.call_run(&mut self.store, input)?)
    }
}

fn linker(engine: &Engine) -> Result<Linker<State>> {
    let mut linker = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    Ok(linker)
}

fn instantiate(engine: &Engine, linker: &Linker<State>, component: &Component) -> Result<Loaded> {
    // Пустой WasiCtx: ни файлов, ни сети, ни переменных окружения.
    let state = State { ctx: WasiCtxBuilder::new().build(), table: ResourceTable::new() };
    let mut store = Store::new(engine, state);
    let package = BurnexPackage::instantiate(&mut store, component, linker)?;
    Ok(Loaded { store, package })
}

fn rss_mb() -> f64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64) * p).ceil() as usize;
    sorted[idx.clamp(1, sorted.len()) - 1]
}

fn wasm_path(pkg: &Path, profile: &str) -> Result<PathBuf> {
    let name = pkg.file_name().context("имя пакета")?.to_string_lossy().replace('-', "_");
    Ok(pkg.join("target/wasm32-wasip2").join(profile).join(format!("{name}.wasm")))
}

fn cargo_build(pkg: &Path, release: bool) -> Result<Duration> {
    let started = Instant::now();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--quiet", "--target", "wasm32-wasip2"]).current_dir(pkg);
    if release {
        cmd.arg("--release");
    }
    let out = cmd.output().context("запуск cargo")?;
    if !out.status.success() {
        bail!("сборка не удалась:\n{}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(started.elapsed())
}

/// Гипотеза 2: n правок подряд, каждая от записи файла до успешного вызова
/// новой версии в живом процессе. Старая версия остаётся загруженной до конца
/// шага и отвечает сама за себя: это основа гипотезы 1.
pub fn edits(pkg: &Path, n: usize, release: bool) -> Result<()> {
    let profile = if release { "release" } else { "debug" };
    let source = pkg.join("src/lib.rs");
    let original = std::fs::read_to_string(&source)?;
    let engine = Engine::default();
    let linker = linker(&engine)?;
    let wasm = wasm_path(pkg, profile)?;

    cargo_build(pkg, release)?;
    let mut current = instantiate(&engine, &linker, &Component::from_file(&engine, &wasm)?)?;

    println!("правка  cargo_мс  компиляция_мс  экземпляр_мс  вызов_мс  всего_мс");
    let mut totals = Vec::new();
    let mut parts = [0.0f64; 4];
    let outcome = (|| -> Result<()> {
        for i in 1..=n {
            let mark = format!("edit-{i}");
            let line = format!("const MARK: &str = \"{mark}\";");
            let edited: String = original
                .lines()
                .map(|l| if l.starts_with("const MARK") { line.as_str() } else { l })
                .collect::<Vec<_>>()
                .join("\n");
            let started = Instant::now();
            std::fs::write(&source, edited + "\n")?;
            let cargo = cargo_build(pkg, release)?;
            let t = Instant::now();
            let component = Component::from_file(&engine, &wasm)?;
            let compile = t.elapsed();
            let t = Instant::now();
            let mut next = instantiate(&engine, &linker, &component)?;
            let inst = t.elapsed();
            let t = Instant::now();
            let answer = next.call("ping")?;
            let call = t.elapsed();
            let total = started.elapsed();
            if !answer.contains(&mark) {
                bail!("новая версия не ответила: {answer}");
            }
            // Прежняя версия ещё жива и отвечает по-старому.
            let old = current.call("ping")?;
            if old.contains(&mark) {
                bail!("старая версия ответила как новая: {old}");
            }
            current = next;
            println!(
                "{i:>6}  {:>8.0}  {:>13.0}  {:>12.1}  {:>8.2}  {:>8.0}",
                ms(cargo), ms(compile), ms(inst), ms(call), ms(total)
            );
            for (acc, d) in parts.iter_mut().zip([cargo, compile, inst, call]) {
                *acc += ms(d);
            }
            totals.push(ms(total));
        }
        Ok(())
    })();
    std::fs::write(&source, original)?;
    outcome?;

    totals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let k = n as f64;
    println!(
        "профиль {profile}: p50 {:.0} мс, p95 {:.0} мс, макс {:.0} мс; в среднем cargo {:.0}, компиляция {:.0}, экземпляр {:.1}, вызов {:.2}",
        percentile(&totals, 0.5), percentile(&totals, 0.95), totals[totals.len() - 1],
        parts[0] / k, parts[1] / k, parts[2] / k, parts[3] / k
    );
    Ok(())
}

/// Гипотеза 10: память процесса с n пакетами, первая загрузка, цена вызова.
/// Каждый пакет компилируется отдельно, как компилировались бы разные пакеты.
pub fn load(wasm: &Path, n: usize) -> Result<()> {
    let bytes = std::fs::read(wasm)?;
    println!("файл пакета: {:.2} МБ", bytes.len() as f64 / 1e6);
    println!("память пустого процесса: {:.1} МБ", rss_mb());

    let t = Instant::now();
    let engine = Engine::default();
    let linker = linker(&engine)?;
    println!("движок и WASI: {:.1} мс, память {:.1} МБ", ms(t.elapsed()), rss_mb());

    let mut loaded = Vec::new();
    for i in 1..=n {
        let t = Instant::now();
        let component = Component::new(&engine, &bytes)?;
        let compile = t.elapsed();
        let t = Instant::now();
        let mut package = instantiate(&engine, &linker, &component)?;
        let inst = t.elapsed();
        let t = Instant::now();
        package.call("first")?;
        let first = t.elapsed();
        loaded.push(package);
        if i == 1 || i == n {
            println!(
                "пакетов {i}: компиляция {:.0} мс, экземпляр {:.2} мс, первый вызов {:.2} мс, память {:.1} МБ",
                ms(compile), ms(inst), ms(first), rss_mb()
            );
        }
    }

    // Заранее скомпилированный пакет: так его раздавал бы маркетплейс или кэш.
    let component = Component::new(&engine, &bytes)?;
    let precompiled = component.serialize()?;
    let t = Instant::now();
    // SAFETY: байты только что получены от того же движка.
    let restored = unsafe { Component::deserialize(&engine, &precompiled)? };
    let restore = t.elapsed();
    let t = Instant::now();
    let mut warm = instantiate(&engine, &linker, &restored)?;
    warm.call("first")?;
    println!(
        "из готовой компиляции ({:.2} МБ): загрузка {:.2} мс, экземпляр и первый вызов {:.2} мс",
        precompiled.len() as f64 / 1e6, ms(restore), ms(t.elapsed())
    );

    let calls = 100_000;
    let t = Instant::now();
    for _ in 0..calls {
        loaded[0].call("ping")?;
    }
    let per = t.elapsed().as_secs_f64() * 1e6 / calls as f64;
    println!("вызов через границу: {per:.2} мкс в среднем за {calls} вызовов, память {:.1} МБ", rss_mb());

    // Новый экземпляр на каждый вызов: так изолируются прогоны друг от друга.
    let fresh = 1000;
    let t = Instant::now();
    for _ in 0..fresh {
        instantiate(&engine, &linker, &restored)?.call("ping")?;
    }
    println!(
        "новый экземпляр на вызов: {:.1} мкс в среднем за {fresh} раз, память {:.1} МБ",
        t.elapsed().as_secs_f64() * 1e6 / fresh as f64, rss_mb()
    );
    Ok(())
}
