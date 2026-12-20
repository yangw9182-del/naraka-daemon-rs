//! 日志与状态文件。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

pub fn now_str() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Write-Log 等价：`yyyy-MM-dd HH:mm:ss [LEVEL] msg` 追加写入（UTF-8 无 BOM，CRLF）。
pub fn write_log(path: &Path, level: &str, msg: &str) {
    let line = format!("{} [{}] {}\r\n", now_str(), level, msg);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 亮度值日志格式：None -> `未知`，Some(N) -> `N%`。
pub fn bri_text(v: Option<i32>) -> String {
    match v {
        Some(n) => format!("{n}%"),
        None => "未知".to_string(),
    }
}

pub fn bri_num_text(v: Option<i32>) -> String {
    match v {
        Some(n) => format!("{n}"),
        None => "未知".to_string(),
    }
}
