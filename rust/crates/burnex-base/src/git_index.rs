//! Снимок индекса git. `git apply --3way` при конфликте записывает его стороны
//! в индекс пользователя; отказавшее наложение обязано вернуть индекс прежним.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, str};

pub struct GitIndex {
    path: PathBuf,
    /// `None` — индекса ещё не было.
    content: Option<Vec<u8>>,
}

impl GitIndex {
    pub fn capture(dir: &Path) -> io::Result<Self> {
        let output = Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--git-path", "index"]).output()?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        let path = dir.join(str::from_utf8(&output.stdout).map_err(io::Error::other)?.trim_end_matches('\n'));
        let content = match fs::read(&path) {
            Ok(content) => Some(content),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { path, content })
    }

    pub fn restore(&self) -> io::Result<()> {
        match &self.content {
            Some(content) => {
                let draft = self.path.with_extension(format!("burnex-{}", std::process::id()));
                fs::write(&draft, content)?;
                fs::rename(&draft, &self.path)
            }
            None => match fs::remove_file(&self.path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        }
    }
}
