//! naraka_idle_state.json 读写（带 BOM、4 空格缩进、字段顺序与 PowerShell 版一致）。

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct RestoreItem {
    pub name: String,
    #[serde(rename = "Exe")]
    pub exe: String,
    #[serde(rename = "Args")]
    pub args: String,
    #[serde(rename = "WorkDir")]
    pub work_dir: String,
    #[serde(rename = "MB")]
    pub mb: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct StateFile {
    pub created_at: String,
    pub game_exe: String,
    pub items: Vec<RestoreItem>,
}

const BOM: &str = "\u{feff}";

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

pub fn serialize_state(st: &StateFile) -> String {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    if serde::Serialize::serialize(st, &mut ser).is_ok() {
        String::from_utf8(buf).unwrap_or_default()
    } else {
        "{}".to_string()
    }
}

pub fn write_state(path: &Path, st: &StateFile) -> std::io::Result<()> {
    let body = serialize_state(st);
    let mut content = String::with_capacity(body.len() + BOM.len() + 2);
    content.push('\u{feff}');
    content.push_str(&body);
    content.push_str("\r\n");
    fs::write(path, content.as_bytes())
}

/// 读取状态文件（去 BOM、容错）。失败返回 None。
pub fn read_state(path: &Path) -> Option<StateFile> {
    let raw = fs::read_to_string(path).ok()?;
    let clean = strip_bom(&raw).trim();
    if clean.is_empty() {
        return None;
    }
    serde_json::from_str::<StateFile>(clean).ok()
}

/// Clear-IdleState 等价：保留 CreatedAt/GameExe，把 Items 清空写回。异常吞掉。
pub fn clear_idle_state(path: &Path) {
    if !path.exists() {
        return;
    }
    let Some(mut st) = read_state(path) else {
        return;
    };
    st.items.clear();
    let _ = write_state(path, &st);
}

/// 应用目录缓存（naraka_apps_catalog.json）：记录见过的可恢复应用（名称/路径/参数/工作目录），
/// 供手动一键切换在状态文件为空时仍能按名单恢复；与状态文件不同，它不随恢复/自愈清空。
pub fn read_catalog(path: &Path) -> Vec<RestoreItem> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let clean = strip_bom(&raw).trim();
    if clean.is_empty() {
        return Vec::new();
    }
    if let Ok(items) = serde_json::from_str::<Vec<RestoreItem>>(clean) {
        return items;
    }
    serde_json::from_str::<StateFile>(clean)
        .map(|st| st.items)
        .unwrap_or_default()
}

pub fn write_catalog(path: &Path, items: &[RestoreItem]) {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    if serde::Serialize::serialize(&items, &mut ser).is_ok() {
        let mut content = String::from_utf8_lossy(&buf).into_owned();
        content.push_str("\r\n");
        let _ = fs::write(path, content.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_roundtrip() {
        let dir = std::env::temp_dir().join(format!("naraka-cat-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("naraka_apps_catalog.json");
        let items = vec![RestoreItem {
            name: "Nexus".to_string(),
            exe: r"C:\Program Files (x86)\Winstep\Nexus.exe".to_string(),
            args: "autostart".to_string(),
            work_dir: r"C:\Program Files (x86)\Winstep".to_string(),
            mb: 15,
        }];
        write_catalog(&path, &items);
        let got = read_catalog(&path);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "Nexus");
        assert_eq!(got[0].args, "autostart");
        // 兼容状态文件形状（带 CreatedAt/Items 的对象）
        let nested = "\u{feff}{\"CreatedAt\":\"x\",\"GameExe\":\"\",\"Items\":[{\"Name\":\"arke\",\"Exe\":\"a.exe\",\"Args\":\"\",\"WorkDir\":\"\",\"MB\":1}]}";
        fs::write(&path, nested).unwrap();
        let got2 = read_catalog(&path);
        assert_eq!(got2.len(), 1);
        assert_eq!(got2[0].name, "arke");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip() {
        let st = StateFile {
            created_at: "2026-12-20 03:15:14".to_string(),
            game_exe: r"C:\Naraka\tool\LootHoarder.exe".to_string(),
            items: vec![RestoreItem {
                name: "arke".to_string(),
                exe: r"C:\Users\Administrator\AppData\Local\Programs\Arke\arke.exe".to_string(),
                args: "--background".to_string(),
                work_dir: r"C:\Users\Administrator\AppData\Local\Programs\Arke".to_string(),
                mb: 88,
            }],
        };
        let text = serialize_state(&st);
        assert!(text.contains("\"CreatedAt\": \"2026-12-20 03:15:14\""));
        assert!(text.contains("    \"GameExe\""));
        assert!(text.contains("\"Items\": ["));
        assert!(text.contains("\"MB\": 88"));
        let parsed: StateFile = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.items[0].name, "arke");
        // 清空后 Items 为 []
        let empty = StateFile {
            items: vec![],
            ..parsed.clone()
        };
        assert!(serialize_state(&empty).contains("\"Items\": []"));
    }

    #[test]
    fn parse_existing_sample() {
        let sample = "\u{feff}{\n    \"CreatedAt\": \"2026-12-20 03:15:14\",\n    \"GameExe\": \"C:\\\\Naraka\\\\tool\\\\LootHoarder.exe\",\n    \"Items\": []\n}";
        let cleaned = strip_bom(sample);
        let st: StateFile = serde_json::from_str(cleaned).unwrap();
        assert_eq!(st.created_at, "2026-12-20 03:15:14");
        assert!(st.items.is_empty());
    }
}
