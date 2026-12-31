//! Пакеты через настоящую команду `burnex`: согласие на права и на код вне песочницы,
//! отключение встроенных пакетов.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Bed(tempfile::TempDir);

impl Bed {
    fn new() -> Self {
        let bed = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(bed.project().join(".burnex")).unwrap();
        fs::write(bed.project().join(".burnex/config.yml"), "version: 1\n").unwrap();
        bed
    }

    fn project(&self) -> PathBuf {
        self.0.path().join("project")
    }

    fn command(&self, args: &[&str]) -> Command {
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../dist/src/bin.js").canonicalize().expect("соберите движок командой `npm run build`");
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.args(args).current_dir(self.project()).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", self.0.path()).env("BURNEX_NODE_BIN", bin).env("BURNEX_EXECUTOR", "rust").stdin(Stdio::null());
        command
    }

    /// Код завершения и вся печать.
    fn burnex(&self, args: &[&str]) -> (i32, String) {
        let output = self.command(args).output().unwrap();
        (output.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }
}

#[test]
fn installed_code_outside_the_sandbox_waits_for_its_own_flag() {
    let bed = Bed::new();
    let source = bed.0.path().join("source/tools");
    fs::create_dir_all(source.join("steps/hello")).unwrap();
    fs::write(source.join("package.yml"), "version: 1\nkind: package\nname: tools\ndescription: Чужой\npackage_version: 1.0.0\n").unwrap();
    fs::write(source.join("steps/hello/step.yml"), "version: 1\nkind: step\nname: hello\ndescription: Привет\nfile: ./go.sh\n").unwrap();
    fs::write(source.join("steps/hello/go.sh"), "#!/bin/bash\ntouch \"$HOME/ran\"\n").unwrap();
    fs::write(bed.project().join("pipeline.yml"), "version: 1\nkind: pipeline\nname: one\njobs: { only: { steps: [{ id: go, uses: hello }] } }\n").unwrap();
    let ran = || bed.0.path().join("ran").exists();

    // Согласие на права кода вне песочницы не касается.
    let (code, printed) = bed.burnex(&["install", source.to_str().unwrap(), "--yes"]);
    assert_eq!(code, 1, "{printed}");
    assert!(printed.contains("вне песочницы: steps") && printed.contains("package enable tools --allow-native"), "{printed}");
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 2, "{printed}");
    assert!(!ran());

    let (code, printed) = bed.burnex(&["package", "enable", "tools", "--allow-native"]);
    assert_eq!(code, 0, "{printed}");
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 0, "{printed}");
    assert!(ran());

    // Отключённый пакет шага не даёт.
    assert_eq!(bed.burnex(&["package", "disable", "tools"]).0, 0);
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 2, "{printed}");
    assert!(printed.contains("отключён"), "{printed}");
}
