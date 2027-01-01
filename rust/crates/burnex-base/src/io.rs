//! Отказы файловых операций словами Node.

/// Сообщение ошибки файловой операции в том виде, в каком его даёт Node.
pub fn io_message(error: &std::io::Error, call: &str, path: &str) -> String {
    let (code, text) = match error.raw_os_error() {
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EISDIR) => return "EISDIR: illegal operation on a directory, read".to_string(),
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        Some(libc::EEXIST) => ("EEXIST", "file already exists"),
        Some(libc::EPERM) => ("EPERM", "operation not permitted"),
        Some(libc::EROFS) => ("EROFS", "read-only file system"),
        Some(libc::ENOSPC) => ("ENOSPC", "no space left on device"),
        _ => return format!("{error}, {call} '{path}'"),
    };
    format!("{code}: {text}, {call} '{path}'")
}
