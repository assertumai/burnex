//! Демон интерфейса: команды `up` и `down`, файл `ui.pid`, журнал `ui.log` и автозапуск launchd.
//! Перенос `src/parts/ui/commands/{up,down}.ts` и `daemon/{daemon,launchd}.ts`; демоном работает
//! эта же программа: `burnex up --foreground`.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use burnex_base::Fault;
use burnex_document::config::resolve::{CABINET_DIR_NAME, LEGACY_CABINET_DIR_NAME, ResolveOptions, home_root, resolve_config};
use burnex_journal::clock::{iso, now_ms};
use burnex_journal::alive::is_process_alive;
use burnex_kernel::Kernel;
use burnex_server::launch::detached;
use burnex_shellviews::exit_log::note_orphan_daemon;
use burnex_shellviews::system::{AGENT_LABEL, install_manifest, node_platform};
use serde_json::{Value, json};

/// Метка агента до переименования: её агент выгружается, иначе рядом поднялся бы второй демон на том же порту.
const LEGACY_AGENT_LABEL: &str = "ai.stepcast.daemon";
const CONFIG_ERROR: i32 = 2;

const UP_HELP: &str = "\
burnex up — поднять интерфейс: наблюдение за всеми прогонами в браузере
  --foreground — держать сервер в текущем терминале, не отсоединяя его
  --install — поставить демон на автозапуск через launchd (только macOS)
  --port — порт вместо ui.port конфигурации; только вместе с --foreground
";
const DOWN_HELP: &str = "\
burnex down — остановить интерфейс
  --uninstall — заодно убрать автозапуск через launchd (только macOS)
";

/// Файлы демона в доме Burnex.
struct Files {
    pid: PathBuf,
    log: PathBuf,
}

/// Запись о демоне: кто и на каком порту слушает.
struct Record {
    pid: i32,
    port: u64,
    started_at: String,
}

impl Files {
    fn of(burnex_home: &Path) -> Self {
        Self { pid: burnex_home.join("ui.pid"), log: burnex_home.join("ui.log") }
    }

    fn record(&self) -> Option<Record> {
        let raw: Value = serde_json::from_str(&fs::read_to_string(&self.pid).ok()?).ok()?;
        // Ноль и отрицательные номера обозначают группы процессов: сигнал по ним ушёл бы не демону.
        let pid = i32::try_from(raw["pid"].as_i64()?).ok().filter(|pid| *pid > 0)?;
        Some(Record { pid, port: raw["port"].as_u64()?, started_at: raw["started_at"].as_str().unwrap_or_default().to_string() })
    }

    /// Живой демон. Осиротевшая запись (убит, перезагрузка) стирается и не считается.
    fn running(&self) -> Option<Record> {
        let record = self.record()?;
        let since = burnex_views::reader::date_ms(&record.started_at);
        if is_process_alive(record.pid, since) {
            return Some(record);
        }
        fs::remove_file(&self.pid).ok();
        None
    }

    /// Остановить демон. `false` — останавливать было нечего.
    fn stop(&self) -> bool {
        let running = self.running();
        if let Some(record) = &running {
            // SAFETY: номер процесса положителен; исчезнувший процесс — тот же исход.
            unsafe { libc::kill(record.pid, libc::SIGTERM) };
        }
        fs::remove_file(&self.pid).ok();
        running.is_some()
    }

    /// Запустить демон отсоединённым: та же команда с `--foreground`, вывод — в журнал.
    fn start(&self, entry: &Path) -> Result<u32> {
        let log = fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&self.log).with_context(|| format!("не открыт журнал {}", self.log.display()))?;
        let child = detached(Command::new(entry).args(["up", "--foreground"]).stdout(log.try_clone()?).stderr(log)).spawn().context("не удалось запустить демон интерфейса")?;
        Ok(child.id())
    }

    fn write(&self, pid: u32, port: u16, cwd: &Path) -> Result<()> {
        let record = json!({ "pid": pid, "port": port, "started_at": iso(now_ms()), "cwd": cwd });
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&self.pid)?;
        Ok(writeln!(file, "{}", serde_json::to_string_pretty(&record)?)?)
    }
}

/// Агент автозапуска: его метка и файл постоянны, поэтому `down` находит его без конфигурации.
struct Agent {
    user_home: PathBuf,
}

impl Agent {
    fn plist(&self, label: &str) -> PathBuf {
        self.user_home.join("Library/LaunchAgents").join(format!("{label}.plist"))
    }

    /// Домен launchd пользователя.
    fn domain() -> String {
        // SAFETY: вызов без аргументов и без отказа.
        format!("gui/{}", unsafe { libc::getuid() })
    }

    /// Выгрузить агент; `false` — он не был загружен.
    fn bootout(label: &str) -> bool {
        Command::new("launchctl").args(["bootout", &format!("{}/{label}", Self::domain())]).stdin(Stdio::null()).output().is_ok_and(|output| output.status.success())
    }

    /// Выгрузить, оставив файл: иначе `KeepAlive` поднял бы остановленный демон заново.
    fn unload(&self) -> bool {
        if node_platform() != "darwin" {
            return false;
        }
        if self.plist(LEGACY_AGENT_LABEL).exists() {
            Self::bootout(LEGACY_AGENT_LABEL);
        }
        self.plist(AGENT_LABEL).exists() && Self::bootout(AGENT_LABEL)
    }

    /// Выгрузить и удалить файл. `false` — файла не было.
    fn remove(&self, label: &str) -> Result<bool> {
        let plist = self.plist(label);
        if !plist.exists() {
            return Ok(false);
        }
        Self::bootout(label);
        fs::remove_file(&plist).with_context(|| format!("не удалён {}", plist.display()))?;
        Ok(true)
    }

    /// Записать файл агента и загрузить его. Прежний выгружается первым: загруженную метку launchd второй раз не берёт.
    fn install(&self, text: &str) -> Result<PathBuf> {
        let plist = self.plist(AGENT_LABEL);
        fs::create_dir_all(plist.parent().unwrap_or(&self.user_home))?;
        fs::write(&plist, text).with_context(|| format!("не записан {}", plist.display()))?;
        self.remove(LEGACY_AGENT_LABEL)?;
        Self::bootout(AGENT_LABEL);
        let output = Command::new("launchctl").arg("bootstrap").arg(Self::domain()).arg(&plist).stdin(Stdio::null()).output().context("не запущен launchctl")?;
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let reason = if reason.is_empty() { format!("код возврата {}", output.status.code().unwrap_or(1)) } else { reason };
        ensure!(output.status.success(), Fault::new("launchctl не загрузил агент автозапуска").hint(reason));
        Ok(plist)
    }
}

fn xml(value: &str) -> String {
    format!("<string>{}</string>", value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;"))
}

/// Файл агента. У launchd своего окружения нет: без `PATH` демон не найдёт агентов и `git`, без
/// `SSH_AUTH_SOCK` — ключей. Пустая переменная не пишется: пустой сокет хуже отсутствующего.
fn plist_text(entry: &Path, cwd: &Path, log: &Path, env: &[(&str, String)]) -> String {
    let (entry, cwd, log) = (xml(&entry.to_string_lossy()), xml(&cwd.to_string_lossy()), xml(&log.to_string_lossy()));
    let label = xml(AGENT_LABEL);
    let env: String = env.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("\n    <key>{name}</key>\n    {}", xml(value))).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  {label}
  <key>ProgramArguments</key>
  <array>
    {entry}
    <string>up</string>
    <string>--foreground</string>
  </array>
  <key>WorkingDirectory</key>
  {cwd}
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>EnvironmentVariables</key>
  <dict>{env}
  </dict>
  <key>StandardOutPath</key>
  {log}
  <key>StandardErrorPath</key>
  {log}
</dict>
</plist>
"#
    )
}

/// Программа, которой поднимают демон. Установка релизами даёт путь через `current`: тогда
/// переключение ссылки и есть обновление, а путь в конкретный релиз остался бы на старом коде.
fn daemon_entry(burnex_home: &Path, engine_root: Option<&Path>) -> Result<PathBuf> {
    let managed = || {
        let manifest = install_manifest(burnex_home).ok()?.filter(|manifest| manifest["method"] == "managed")?;
        let releases = PathBuf::from(manifest["releases_dir"].as_str()?);
        let inside = engine_root?.canonicalize().ok()?.starts_with(releases.canonicalize().ok()?);
        Some(releases.join("current/bin/burnex")).filter(|entry| inside && entry.exists())
    };
    managed().map_or_else(|| std::env::current_exe().context("не найден путь к программе burnex"), Ok)
}

/// Перенос `~/.stepcast` → `~/.burnex`; на прежнем месте — ссылка, через неё работает установленный релиз.
fn migrate_home(user_home: &Path) -> Result<()> {
    let (from, to) = (user_home.join(LEGACY_CABINET_DIR_NAME), user_home.join(CABINET_DIR_NAME));
    if to.exists() || !fs::symlink_metadata(&from).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    fs::rename(&from, &to)?;
    symlink(CABINET_DIR_NAME, &from)?;
    println!("домашний каталог {} переименован в {}; на прежнем месте оставлена ссылка для установленного релиза", from.display(), to.display());
    Ok(())
}

fn require_macos(flag: &str) -> Result<()> {
    ensure!(node_platform() == "darwin", Fault::new(format!("{flag} работает только на macOS")).hint("Автозапуск демона устроен через launchd, которого нет на этой системе"));
    Ok(())
}

/// Отказ разбора вызова: что не так и справка команды.
fn misused(message: &str, help: &str) -> Result<i32> {
    eprintln!("ошибка: {message}\n{}", help.trim_end());
    Ok(CONFIG_ERROR)
}

fn user_home() -> Result<PathBuf> {
    std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from).context("не задана переменная HOME")
}

/// `burnex up`. Без `--foreground` отсоединяется: наблюдательный пункт поднят всегда, а команду,
/// занявшую терминал, закрывают вместе с окном.
pub fn up(kernel: &Arc<Kernel>, args: &[String], engine_root: Option<PathBuf>) -> Result<i32> {
    let (mut foreground, mut install, mut port) = (false, false, None);
    let mut rest = args.iter().map(String::as_str);
    while let Some(word) = rest.next() {
        match word {
            "--help" | "-h" => {
                print!("{UP_HELP}");
                return Ok(0);
            }
            "--foreground" => foreground = true,
            "--install" => install = true,
            "--port" => match rest.next() {
                Some(value) => port = Some(value),
                None => return misused("Флаг --port требует значение", UP_HELP),
            },
            other => match other.strip_prefix("--port=") {
                Some(value) => port = Some(value),
                None => return misused(&format!("Лишний аргумент {other} у команды up"), UP_HELP),
            },
        }
    }
    if install {
        require_macos("--install")?;
    }
    ensure!(port.is_none() || foreground, "--port работает только вместе с --foreground: порт демона задаёт ui.port конфигурации");
    let user_home = user_home()?;
    migrate_home(&user_home)?;
    // Дом перечитывается: перенос мог его сменить.
    let burnex_home = home_root(&user_home);
    let cwd = std::env::current_dir()?;
    let config = match resolve_config(&ResolveOptions { cwd: cwd.clone(), home: user_home.clone(), ..ResolveOptions::default() }) {
        Ok(resolved) => resolved.config,
        Err(fault) => {
            let place = fault.file.as_ref().map(|file| format!("\n  где: {file}")).unwrap_or_default();
            eprintln!("ошибка: {fault}{place}");
            return Ok(CONFIG_ERROR);
        }
    };
    if !cwd.join(CABINET_DIR_NAME).exists() && cwd.join(LEGACY_CABINET_DIR_NAME).exists() {
        println!("предупреждение: кабинет проекта называется .stepcast/ — прежним именем; читается последний выпуск ({}). Переименуйте каталог: git mv .stepcast .burnex", cwd.join(LEGACY_CABINET_DIR_NAME).display());
    }
    let port = match port {
        None => config.ui.port.0 as u16,
        Some(text) => text.parse().ok().with_context(|| format!("--port: нужен номер порта от 0 до 65535, получено «{text}»"))?,
    };
    if foreground {
        return crate::serve::daemon(kernel.clone(), port);
    }

    let files = Files::of(&burnex_home);
    let entry = daemon_entry(&burnex_home, engine_root.as_deref())?;
    fs::create_dir_all(&burnex_home)?;
    if install {
        // Агент займёт порт сам: отсоединённый демон ему мешал бы.
        files.stop();
        let env = ["PATH", "SSH_AUTH_SOCK"].map(|name| (name, std::env::var(name).unwrap_or_default()));
        let plist = Agent { user_home }.install(&plist_text(&entry, &cwd, &files.log, &env))?;
        println!("автозапуск установлен: {}", plist.display());
        println!("витрина: http://127.0.0.1:{port}");
        println!("убрать автозапуск: burnex down --uninstall");
        return Ok(0);
    }

    // Повторный запуск — не ошибка: человек хочет открыть страницу, а не узнать, что она уже открыта.
    // Запись читается до проверки: та стирает осиротевший файл молча.
    let previous = files.record();
    if let Some(running) = files.running() {
        println!("витрина: http://127.0.0.1:{}", running.port);
        let started = if running.started_at.is_empty() { String::new() } else { format!(", запущен {}", running.started_at) };
        println!("процесс: {}{started}", running.pid);
        return Ok(0);
    }
    if let Some(previous) = previous {
        note_orphan_daemon(&files.log.to_string_lossy(), now_ms(), previous.pid.unsigned_abs(), &previous.started_at);
    }
    let pid = files.start(&entry)?;
    files.write(pid, port, &cwd)?;
    println!("витрина: http://127.0.0.1:{port}");
    println!("процесс: {pid}");
    println!("остановить: burnex down");
    Ok(0)
}

/// `burnex down`. Отсутствие демона не ошибка: человек хотел, чтобы интерфейс не работал, и он не работает.
/// Агент выгружается первым: пока он загружен, `KeepAlive` поднимал бы убитый демон заново.
pub fn down(args: &[String]) -> Result<i32> {
    let uninstall = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => false,
        ["--uninstall"] => true,
        ["--help" | "-h"] => {
            print!("{DOWN_HELP}");
            return Ok(0);
        }
        [other, ..] => return misused(&format!("Лишний аргумент {other} у команды down"), DOWN_HELP),
    };
    if uninstall {
        require_macos("--uninstall")?;
    }
    let user_home = user_home()?;
    let files = Files::of(&home_root(&user_home));
    let agent = Agent { user_home };
    // Оба удаления исполняются: прежняя метка могла остаться рядом с новой.
    let removed = uninstall && (agent.remove(LEGACY_AGENT_LABEL)? | agent.remove(AGENT_LABEL)?);
    let unloaded = !uninstall && agent.unload();
    let stopped = files.stop();
    println!("{}", if stopped || unloaded || removed { "витрина остановлена" } else { "витрина не запущена" });
    if uninstall {
        println!("{}", if removed { "автозапуск удалён" } else { "автозапуск не установлен" });
    }
    Ok(0)
}
