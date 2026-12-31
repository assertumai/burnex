//! Команды `burnex connection`: подключения создаёт и раздаёт пользователь.

use std::io::{IsTerminal, Read};
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use burnex_kernel::{Kernel, TokenInput};
use burnex_manifest::TokenSource;

const HELP: &str = "\
burnex connection add <пакет> [откуда токен] [--yes] [--no-check]

Откуда токен:
  (ничего)                    Спросить в терминале без показа на экране и положить в хранилище ОС
  --token-stdin               Прочитать токен из стандартного ввода и положить в хранилище ОС
  --keychain <сервис>:<имя>   Взять запись хранилища ОС, которую вы создали сами
  --env <ПЕРЕМЕННАЯ>          Читать токен из переменной окружения
  --no-token                  Без токена

--yes       Одобрить адреса интеграции без вопроса
--no-check  Не проверять связь
";

pub fn run(kernel: &Arc<Kernel>, words: &[&str]) -> Result<i32> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    match words {
        [] | ["--help" | "-h"] => {
            print!("{HELP}");
            Ok(0)
        }
        ["list"] => list(kernel),
        ["add", package, flags @ ..] => runtime.block_on(add(kernel, package, flags)),
        ["check", name] => {
            runtime.block_on(kernel.check_connection(name))?;
            println!("Подключение «{name}» работает.");
            Ok(0)
        }
        ["grant", name, package] => {
            kernel.grant(name, package, true)?;
            println!("Пакет «{package}» получил подключение «{name}».");
            Ok(0)
        }
        ["revoke", name, package] => {
            kernel.grant(name, package, false)?;
            println!("У пакета «{package}» больше нет подключения «{name}».");
            Ok(0)
        }
        ["remove", name] => {
            kernel.disconnect(name)?;
            println!("Подключение «{name}» удалено.");
            Ok(0)
        }
        _ => bail!("команда не разобрана. Справка: burnex connection --help"),
    }
}

fn list(kernel: &Kernel) -> Result<i32> {
    let file = kernel.connections()?;
    if file.connections.is_empty() {
        println!("Подключений нет. Создать: burnex connection add <пакет>");
    }
    let snapshot = kernel.snapshot()?;
    for (name, connection) in &file.connections {
        let packages: Vec<String> = connection.packages.iter().map(|key| snapshot.label(key)).collect();
        let token = match &connection.token {
            None => "без токена".to_string(),
            Some(TokenSource::Env(variable)) => format!("токен в переменной {variable}"),
            Some(TokenSource::Keychain { service, .. }) => format!("токен в хранилище ОС, запись {service}"),
        };
        println!("{name}: {}; {token}; пакеты: {}", connection.approved_hosts.join(", "), packages.join(", "));
    }
    Ok(0)
}

async fn add(kernel: &Kernel, package: &str, flags: &[&str]) -> Result<i32> {
    let mut input = None;
    let (mut yes, mut check) = (false, true);
    let mut rest = flags.iter();
    while let Some(flag) = rest.next() {
        match *flag {
            "--yes" => yes = true,
            "--no-check" => check = false,
            "--no-token" => input = Some(TokenInput::None),
            "--token-stdin" => {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                input = Some(TokenInput::Secret(text.trim().to_string()));
            }
            "--env" => {
                let Some(variable) = rest.next() else { bail!("после --env нужно имя переменной") };
                input = Some(TokenInput::Env(variable.to_string()));
            }
            "--keychain" => {
                let Some((service, account)) = rest.next().and_then(|value| value.split_once(':')) else { bail!("после --keychain нужно <сервис>:<имя>") };
                input = Some(TokenInput::Existing { service: service.to_string(), account: account.to_string() });
            }
            other => bail!("неизвестный флаг {other}. Справка: burnex connection --help"),
        }
    }

    let integration = kernel.integration(package)?;
    let terminal = std::io::stdin().is_terminal();
    println!("Пакет «{package}» работает с сервисом «{}» и просит доступ к адресам:", integration.service);
    for host in &integration.hosts {
        println!("  {host}");
    }
    println!("На другие адреса запросы этого подключения не пойдут.");
    if !yes {
        ensure!(terminal, "адреса не одобрены. Одобрить без вопроса: --yes");
        if !crate::confirm("Одобрить адреса?")? {
            return Ok(1);
        }
    }
    let input = match input {
        Some(input) => input,
        None => {
            ensure!(terminal, "токен не задан. Варианты: burnex connection --help");
            let secret = rpassword::prompt_password("Токен (на экране не показывается): ")?;
            ensure!(!secret.trim().is_empty(), "токен пуст");
            TokenInput::Secret(secret.trim().to_string())
        }
    };
    let name = kernel.connect(package, &integration, input, check).await?;
    let checked = if check && integration.check.is_some() { ", связь проверена" } else { "" };
    println!("Подключение «{name}» создано{checked}. Пакет «{package}» может им пользоваться.");
    Ok(0)
}
