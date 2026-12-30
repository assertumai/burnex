//! Данные и журнал пакета. Экземпляр пакета живёт один вызов: всё, что он помнит
//! дольше, лежит в файле ядра. У каждого пакета файл свой.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};

use crate::clock::now_iso;
use crate::lock::{with_lock, write_atomic};
use crate::registry::Kernel;

const MAX_KEY_BYTES: usize = 256;
const MAX_VALUE_BYTES: usize = 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOG_LINE_BYTES: usize = 8 * 1024;

impl Kernel {
    fn store_file(&self, package_key: &str) -> PathBuf {
        self.paths.kernel_dir().join("store").join(format!("{}.json", package_key.replace('/', "-")))
    }

    fn store_read(&self, package_key: &str) -> Result<BTreeMap<String, String>> {
        let file = self.store_file(package_key);
        match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("не разобран {}", file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error).with_context(|| format!("не прочитан {}", file.display())),
        }
    }

    pub fn store_get(&self, package_key: &str, key: &str) -> Result<Option<String>> {
        Ok(self.store_read(package_key)?.remove(key))
    }

    pub fn store_keys(&self, package_key: &str) -> Result<Vec<String>> {
        Ok(self.store_read(package_key)?.into_keys().collect())
    }

    /// Записать значение; `None` удаляет ключ.
    pub fn store_set(&self, package_key: &str, key: &str, value: Option<&str>) -> Result<()> {
        ensure!(!key.is_empty() && key.len() <= MAX_KEY_BYTES, "ключ: от 1 до {MAX_KEY_BYTES} байт");
        ensure!(value.is_none_or(|value| value.len() <= MAX_VALUE_BYTES), "значение больше {} МБ", MAX_VALUE_BYTES / 1024 / 1024);
        let file = self.store_file(package_key);
        let dir = file.parent().expect("папка хранилища").to_path_buf();
        with_lock(&dir, &format!("{}.store", package_key.replace('/', "-")), || {
            let mut data = self.store_read(package_key)?;
            match value {
                Some(value) => data.insert(key.to_string(), value.to_string()),
                None => data.remove(key),
            };
            let total: usize = data.iter().map(|(key, value)| key.len() + value.len()).sum();
            ensure!(total <= MAX_TOTAL_BYTES, "хранилище пакета больше {} МБ", MAX_TOTAL_BYTES / 1024 / 1024);
            write_atomic(&file, &serde_json::to_string(&data)?)
        })
    }

    /// Строка журнала пакета. Сбой записи вызов не роняет.
    pub fn package_log(&self, package_key: &str, level: &str, message: &str) {
        let dir = self.paths.kernel_dir().join("logs");
        let _ = fs::create_dir_all(&dir);
        let mut end = message.len().min(MAX_LOG_LINE_BYTES);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        let line = format!("{} {level} {}\n", now_iso(), message[..end].replace('\n', "\\n"));
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(dir.join(format!("{}.log", package_key.replace('/', "-")))) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::paths::Paths;
    use crate::registry::Kernel;

    #[test]
    fn store_keeps_values_per_package() {
        let home = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        assert_eq!(kernel.store_get("gh", "etag").unwrap(), None);
        kernel.store_set("gh", "etag", Some("abc")).unwrap();
        kernel.store_set("proj/gh", "etag", Some("other")).unwrap();
        assert_eq!(kernel.store_get("gh", "etag").unwrap().as_deref(), Some("abc"));
        assert_eq!(kernel.store_keys("proj/gh").unwrap(), ["etag"]);
        kernel.store_set("gh", "etag", None).unwrap();
        assert!(kernel.store_keys("gh").unwrap().is_empty());
        assert!(kernel.store_set("gh", "", Some("x")).is_err());
        assert!(kernel.store_set("gh", "big", Some(&"x".repeat(2 * 1024 * 1024))).is_err());

        kernel.package_log("gh", "info", "строка\nвторая");
        let log = std::fs::read_to_string(home.path().join("kernel/logs/gh.log")).unwrap();
        assert!(log.ends_with(" info строка\\nвторая\n"));
    }
}
