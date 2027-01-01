//! Вызов git с путями без экранирования.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Result, bail};

/// `git -C <dir> -c core.quotePath=false …`.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(["-c", "core.quotePath=false"]).args(args).stdin(Stdio::null()).output()?;
    if !output.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
