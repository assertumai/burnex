//! Настройки агентов и выбор пользователя: чтение и запись совпадают с движком
//! на Node — и ответ, и файл `config.yml` после правки.

mod common;

use std::fs;
use std::path::Path;

use burnex_project::Refusal;
use burnex_project::pipeline_agents::write_pipeline_agent;
use burnex_project::settings::{read_settings, write_settings};
use common::{place, reference, root, same, write};
use serde_json::{Value, json};

fn file_text(home: &Path) -> Option<String> {
    fs::read_to_string(home.join(".burnex/config.yml")).ok()
}

fn restore(home: &Path, text: &Option<String>) {
    match text {
        Some(text) => write(&home.join(".burnex/config.yml"), text),
        None => drop(fs::remove_file(home.join(".burnex/config.yml"))),
    }
}

/// Ответ Rust в форме эталона: `ok` либо `error` с признаком отказа по вине запроса.
fn shaped(outcome: Result<Value, Refusal>) -> Value {
    match outcome {
        Ok(value) => json!({ "ok": value }),
        Err(refusal) => json!({ "error": refusal.message, "burnex": refusal.status == 400 }),
    }
}

/// Правка у Node и у Rust с одного и того же файла: сверяются ответ и файл после неё.
/// `false` — настройки не читаются; файл тогда остаётся таким, каким его оставил Node.
fn both(home: &Path, action: &str, patch: &Value) -> bool {
    let before = file_text(home);
    let expected = reference(home, action, &json!({ "home": home, "patch": patch }));
    let after = file_text(home);
    restore(home, &before);
    let actual = if action == "writeSettings" { write_settings(&place(home), patch) } else { write_pipeline_agent(&place(home), patch).map(|done| done.map(|()| Value::Null)) };
    let Some(actual) = actual else {
        assert_eq!(file_text(home), before, "{patch}: отданная правка не должна трогать файл");
        restore(home, &after);
        return false;
    };
    same(&shaped(actual), &expected, &patch.to_string());
    assert_eq!(file_text(home), after, "{patch}");
    true
}

#[test]
fn settings_read_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let home = root(&dir).join("home");
    fs::create_dir_all(&home).unwrap();
    let configs = [
        None,
        Some(""),
        Some("defaults: { agent: codex, model: gpt, effort: high }\nplugins:\n  - burnex/backends/codex\n  - burnex/backends/cursor\n"),
        Some("backends:\n  codex: { default_model: m }\n  copilot: { enabled: false }\n  mine: { command: my-agent, default_model: x, model_tiers: { fast: a, zeta: { model: b, effort: low }, a_b: c, a-b: d, a1: e } }\n  claude:\n    model_tiers: { deep: { model: opus, effort: max }, mini: haiku }\n"),
        Some("agents:\n  smart: { backend: claude, model: opus, effort: high, context: [notes.md, { text: Памятка }] }\n  cheap: { backend: claude, model_tier: fast }\npipeline_agents:\n  p: { agent: smart }\n"),
    ];
    for config in configs {
        restore(&home, &config.map(str::to_string));
        let expected = reference(&home, "settings", &json!({ "home": home }));
        same(&json!({ "ok": read_settings(&place(&home)).unwrap() }), &expected, config.unwrap_or("нет файла"));
    }
    // Чужой плагин и конфигурация, которая не разрешилась, — у Node.
    for config in ["plugins:\n  - ./mine.mjs\n", "nonsense: 1\n"] {
        restore(&home, &Some(config.to_string()));
        assert_eq!(read_settings(&place(&home)), None, "{config}");
    }
}

#[test]
fn settings_are_written_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let home = root(&dir).join("home");
    fs::create_dir_all(&home).unwrap();
    let patches = [
        json!({ "model": "opus" }),
        json!({ "agent": " claude ", "effort": "high" }),
        json!({ "agent": "codex" }),
        json!({ "agent": "nobody" }),
        json!({ "connect": ["codex"] }),
        json!({ "connect": ["codex", "codex"], "connectCodex": true, "agent": "codex" }),
        json!({ "connect": ["claude"] }),
        json!({ "agent": "copilot", "connect": ["copilot"] }),
        json!({ "backends": { "claude": { "defaultModel": "sonnet", "modelTiers": { "fast": { "model": "haiku" }, "deep": { "model": "opus", "effort": "high" }, "custom_x": { "model": "m", "effort": null } } }, "codex": { "modelTiers": { "custom_x": { "model": "5" } } } } }),
        json!({ "backends": { "claude": { "modelTiers": { "fast": { "model": "haiku3" }, "deep": { "model": "opus" } } } } }),
        json!({ "backends": { "ghost": { "defaultModel": "x" } } }),
        json!({ "removeModelTiers": ["fast"] }),
        json!({ "removeModelTiers": ["custom_x", "absent"] }),
        json!({ "profiles": { "smart": { "effort": "high", "model": " opus ", "backend": "claude" }, "cheap": { "backend": "codex", "model_tier": "fast" } } }),
        json!({ "profiles": { "claude": { "backend": "claude" } } }),
        json!({ "profiles": { "default": { "backend": "claude" } } }),
        json!({ "profiles": { "smart": null, "absent": null } }),
        json!({ "profiles": { "cheap": null } }),
        json!({ "backends": { "claude": { "defaultModel": null, "modelTiers": { "deep": { "model": null } } } } }),
        json!({ "model": "", "effort": null }),
        json!({ "model": null }),
        json!({ "model": "true", "effort": "1" }),
        json!({}),
    ];
    let mut led = 0;
    for patch in &patches {
        led += usize::from(both(&home, "writeSettings", patch));
    }
    assert_eq!(led, patches.len(), "все правки этого набора Rust ведёт сам");

    // Ключа `defaults` нет: сброс модели — отказ библиотеки, ответ 500 у обоих.
    restore(&home, &Some("agent_policy: force\n".to_string()));
    assert!(both(&home, "writeSettings", &json!({ "model": null })));
    restore(&home, &None);
    // Файла нет: сбрасывать нечего. Node отвечает здесь внутренней ошибкой 500.
    assert!(write_settings(&place(&home), &json!({ "effort": null })).unwrap().is_ok());
    assert_eq!(file_text(&home), None);

    // Негодная правка отвергается теми же словами и файла не трогает.
    for patch in [
        json!({ "model": 5 }),
        json!({ "nope": 1 }),
        json!({ "nope": 1, "more": 2 }),
        json!([]),
        json!({ "agent": " " }),
        json!({ "agent": null }),
        json!({ "effort": "" }),
        json!({ "connect": "codex" }),
        json!({ "connectCodex": false }),
        json!({ "removeModelTiers": ["Fast"] }),
        json!({ "backends": { "claude": { "modelTiers": { "fast": {} } } } }),
        json!({ "backends": { "claude": { "modelTiers": { "fast": { "model": 1, "x": 1 } } } } }),
        json!({ "profiles": { "a": {} } }),
        json!({ "profiles": { "a": { "backend": 1, "model": 2 } } }),
        json!({ "profiles": { "a": { "backend": "claude", "model": "x", "model_tier": "fast" } } }),
    ] {
        assert!(both(&home, "writeSettings", &patch), "{patch}");
    }
}

/// Файл, который пользователь писал сам: комментарии и вид записи остаются, как у `Document` библиотеки `yaml`.
#[test]
fn settings_with_comments_are_edited_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let home = root(&dir).join("home");
    fs::create_dir_all(&home).unwrap();
    let source = "# мои настройки\nversion: 1\n\n# что по умолчанию\ndefaults:\n  # любимая модель\n  model: opus # до лета\n  effort: \"high\"\n\nbackends:\n  claude:\n    # уровни\n    model_tiers:\n      fast: 'haiku'\n      deep: { model: opus, effort: high }\nagents:\n  smart:\n    backend: claude\n";
    for patch in [
        json!({ "model": "sonnet" }),
        json!({ "effort": "low", "agent": "claude" }),
        json!({ "effort": null }),
        json!({ "connect": ["codex"] }),
        json!({ "backends": { "claude": { "defaultModel": "opus", "modelTiers": { "fast": { "model": "haiku3" }, "deep": { "model": null } } } } }),
        json!({ "removeModelTiers": ["nope"] }),
        json!({ "profiles": { "smart": { "backend": "claude", "model": "opus" }, "doc": { "backend": "claude", "context": ["a.md", { "text": "б" }] } } }),
        json!({ "profiles": { "smart": null } }),
    ] {
        restore(&home, &Some(source.to_string()));
        assert!(both(&home, "writeSettings", &patch), "{patch}");
    }
    for patch in [json!({ "pipeline": "p", "selection": { "model": "opus" } }), json!({ "pipeline": "p", "job": "j", "step": "s", "selection": { "effort": "low" } })] {
        restore(&home, &Some(source.to_string()));
        assert!(both(&home, "writePipelineAgent", &patch), "{patch}");
    }
}

#[test]
fn pipeline_agent_choice_is_written_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let home = root(&dir).join("home");
    fs::create_dir_all(&home).unwrap();
    restore(&home, &Some("agents:\n  smart:\n    backend: claude\n    model: opus\nbackends:\n  copilot:\n    enabled: false\n".to_string()));
    let patches = [
        json!({ "pipeline": "p", "selection": { "agent": "claude", "model": " opus " } }),
        json!({ "pipeline": "p", "selection": { "model_tier": "fast", "effort": "high" } }),
        json!({ "pipeline": "p", "selection": { "model": "sonnet" } }),
        json!({ "pipeline": "p", "job": "work", "step": "a", "selection": { "agent": "smart" } }),
        json!({ "pipeline": "p", "job": "work", "step": "b", "selection": { "agent": "default", "effort": "low" } }),
        json!({ "pipeline": "p", "job": "work", "step": "b", "selection": { "agent": null } }),
        json!({ "pipeline": "p", "job": "work", "step": "b", "selection": { "effort": null } }),
        json!({ "pipeline": "p", "job": "work", "step": "a", "selection": null }),
        json!({ "pipeline": "p", "selection": { "agent": "codex" } }),
        json!({ "pipeline": "p", "selection": { "agent": "copilot" } }),
        json!({ "pipeline": "p", "selection": { "agent": "nobody" } }),
        json!({ "pipeline": "q", "selection": null }),
        json!({ "pipeline": "p", "selection": { "agent": null, "model": null, "effort": null } }),
        json!({ "pipeline": "p", "selection": null }),
        json!({ "pipeline": "p", "job": "work", "step": "a", "selection": { "model": null } }),
    ];
    let mut led = 0;
    for patch in &patches {
        led += usize::from(both(&home, "writePipelineAgent", patch));
    }
    assert_eq!(led, patches.len());
    for patch in [
        json!({ "pipeline": "p", "job": "work", "selection": null }),
        json!({ "pipeline": "", "selection": null }),
        json!({ "pipeline": "p", "selection": { "model": "a", "model_tier": "fast" } }),
        json!({ "pipeline": "p", "selection": { "model_tier": "Fast" } }),
        json!({ "pipeline": "p", "selection": { "x": 1 } }),
        json!({ "pipeline": "p" }),
        json!({}),
    ] {
        assert!(both(&home, "writePipelineAgent", &patch), "{patch}");
    }
}
