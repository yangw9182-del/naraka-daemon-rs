//! 纯文本/路径工具，逐条对应 PowerShell 版 Split-CommandLine / Get-ProcessExeArgs 等。

use crate::lists::CHILD_PROCESS_MARKERS;

pub fn eq_ignore_ascii_case_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// 忽略大小写相等（UTF-8 字节级，非 ASCII 字节要求完全一致，安全）。
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    eq_ignore_ascii_case_bytes(a.as_bytes(), b.as_bytes())
}

pub fn starts_with_ignore_case(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    h.len() >= n.len() && eq_ignore_ascii_case_bytes(&h[..n.len()], n)
}

pub fn contains_ignore_case(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if h.len() < n.len() {
        return false;
    }
    (0..=h.len() - n.len()).any(|i| eq_ignore_ascii_case_bytes(&h[i..i + n.len()], n))
}

/// GetFileNameWithoutExtension 等价（按 basename 去最后一个扩展名）。
pub fn stem(name: &str) -> &str {
    let tail = match name.rfind(['\\', '/']) {
        Some(i) => &name[i + 1..],
        None => name,
    };
    match tail.rfind('.') {
        Some(i) => &tail[..i],
        None => tail,
    }
}

/// 文件名（最后一段）。
pub fn file_name(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// 父目录，对应 Path.GetDirectoryName / Split-Path -Parent（无目录时返回 ""）。
pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    match path.rfind(['\\', '/']) {
        Some(0) => String::new(),
        Some(i) => {
            let d = &path[..i];
            if d.ends_with(':') {
                format!("{d}\\")
            } else {
                d.to_string()
            }
        }
        None => String::new(),
    }
}

fn path_combine(dir: &str, file: &str) -> String {
    if dir.is_empty() {
        file.to_string()
    } else if dir.ends_with('\\') || dir.ends_with('/') {
        format!("{dir}{file}")
    } else {
        format!("{dir}\\{file}")
    }
}

/// Split-CommandLine 等价，返回 (exe, args)。
pub fn split_command_line(command_line: &str) -> (String, String) {
    if command_line.trim().is_empty() {
        return (String::new(), String::new());
    }
    let cmd = command_line.trim();

    // 1) ^\s*"([^"]+)"\s*(.*)$
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(close) = rest.find('"') {
            if close > 0 {
                let exe = &rest[..close];
                let args = rest[close + 1..].trim();
                return (exe.to_string(), args.to_string());
            }
        }
    }

    // 2) IgnoreCase ^(?<exe>.+?\.exe)(?:\s+(?<args>.*))?$
    let lower = cmd.to_ascii_lowercase();
    let bytes = cmd.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(".exe") {
        let end = search_from + rel + 4; // ".exe" 全是 ASCII，字节位置安全
        if end > 4 {
            let remainder = &cmd[end..];
            if remainder.is_empty() {
                let exe = cmd[..end].trim();
                return (exe.to_string(), String::new());
            }
            if remainder
                .chars()
                .next()
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
            {
                let exe = cmd[..end].trim();
                let args = remainder.trim();
                return (exe.to_string(), args.to_string());
            }
        }
        // 尝试后面的 .exe（非贪婪 + 回溯）
        search_from = end - 4 + 1;
        if search_from >= bytes.len() {
            break;
        }
        if !lower.is_char_boundary(search_from) {
            continue;
        }
    }

    // 3) ^\s*(\S+)\s*(.*)$
    match cmd.find(char::is_whitespace) {
        Some(i) => (cmd[..i].to_string(), cmd[i..].trim().to_string()),
        None => (cmd.to_string(), String::new()),
    }
}

/// Get-ProcessExeArgs 等价，返回 (exe, args)。
pub fn get_process_exe_args(command_line: &str, executable_path: &str) -> (String, String) {
    let (p_exe, _) = split_command_line(command_line);
    let cmd = command_line.trim();
    let exe = if !executable_path.is_empty() {
        executable_path.to_string()
    } else {
        p_exe
    };
    if exe.is_empty() {
        return (String::new(), String::new());
    }
    let mut args = String::new();
    if !cmd.is_empty() {
        let no_ext = path_combine(&dirname(&exe), stem(&exe));
        let quoted = format!("\"{exe}\"");
        if starts_with_ignore_case(cmd, &quoted) {
            let start = exe.len() + 2;
            if cmd.len() >= start && cmd.is_char_boundary(start) {
                args = cmd[start..].trim().to_string();
            }
        } else if starts_with_ignore_case(cmd, &exe) {
            let start = exe.len();
            if cmd.len() >= start && cmd.is_char_boundary(start) {
                args = cmd[start..].trim().to_string();
            }
        } else if eq_ignore_case(cmd, &exe)
            || eq_ignore_case(cmd, &no_ext)
            || eq_ignore_case(cmd, file_name(&exe))
        {
            args = String::new();
        } else {
            args = cmd.to_string();
        }
    }
    (exe, args)
}

/// Test-ChildProcess 等价。
pub fn test_child_process(command_line: &str) -> bool {
    if command_line.trim().is_empty() {
        return false;
    }
    CHILD_PROCESS_MARKERS
        .iter()
        .any(|m| contains_ignore_case(command_line, m))
}

/// WorkingSet64 / 1MB，四舍五入（ties-to-even）取整 MB。
pub fn ws_to_mb(ws_bytes: u64) -> i64 {
    (ws_bytes as f64 / 1048576.0).round_ties_even() as i64
}

/// 对应 [math]::Round(x, 1)，输出时去掉末尾 .0（PowerShell 数字默认 ToString）。
pub fn round1(v: f64) -> f64 {
    (v * 10.0).round_ties_even() / 10.0
}

pub fn fmt_ps_number(v: f64) -> String {
    let s = format!("{:.1}", v);
    if let Some(stripped) = s.strip_suffix(".0") {
        stripped.to_string()
    } else {
        s
    }
}

/// 千分位整数（对应 PowerShell {0:N0}）。
pub fn fmt_thousands(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_cases() {
        assert_eq!(
            split_command_line(r#""C:\Program Files\Arke\arke.exe" --background"#),
            (
                r"C:\Program Files\Arke\arke.exe".to_string(),
                "--background".to_string()
            )
        );
        assert_eq!(
            split_command_line(r"C:\a\python.exe -u foo.py"),
            (r"C:\a\python.exe".to_string(), "-u foo.py".to_string())
        );
        assert_eq!(
            split_command_line(r"foo bar"),
            ("foo".to_string(), "bar".to_string())
        );
        assert_eq!(
            split_command_line(r#""C:\a b.exe""#),
            (r"C:\a b.exe".to_string(), String::new())
        );
        assert_eq!(split_command_line("   "), (String::new(), String::new()));
    }

    #[test]
    fn exe_args() {
        let (e, a) = get_process_exe_args(
            r#""C:\Program Files\Arke\arke.exe" --home"#,
            r"C:\Program Files\Arke\arke.exe",
        );
        assert_eq!(e, r"C:\Program Files\Arke\arke.exe");
        assert_eq!(a, "--home");

        let (_, a) = get_process_exe_args(r"C:\a\Nexus.exe autostart", r"C:\a\Nexus.exe");
        assert_eq!(a, "autostart");

        let (_, a) = get_process_exe_args("--something", r"C:\a\GameViewer.exe");
        assert_eq!(a, "--something");

        let (e, a) = get_process_exe_args("--something", "");
        assert_eq!(e, "--something");
        assert_eq!(a, String::new());

        let (_, a) = get_process_exe_args(r"c:\a\wallpaper64.exe", r"C:\a\wallpaper64.exe");
        assert_eq!(a, "");
    }

    #[test]
    fn paths() {
        assert_eq!(stem(r"C:\a\e-search.exe"), "e-search");
        assert_eq!(stem("Lertaro.App.exe"), "Lertaro.App");
        assert_eq!(dirname(r"C:\a\b.exe"), r"C:\a");
        assert_eq!(dirname(r"C:\b.exe"), r"C:\");
        assert_eq!(dirname("b.exe"), "");
        assert_eq!(fmt_thousands(1234), "1,234");
        assert_eq!(fmt_thousands(0), "0");
        assert_eq!(fmt_ps_number(round1(12.34)), "12.3");
        assert_eq!(fmt_ps_number(round1(12.0)), "12");
    }

    #[test]
    fn child_markers() {
        assert!(test_child_process(r#""C:\x\msedge.exe" --type=renderer"#));
        assert!(!test_child_process(r#""C:\x\arke.exe" --background"#));
    }
}
