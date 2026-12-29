//! 命令行参数解析（PowerShell 风格，大小写不敏感）与运行配置。

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub list: bool,
    pub ensure_running: bool,
    pub toggle: bool,
    pub keep_work_apps_flag: bool,
    pub kill_game_viewer: bool,
    pub kill_face_unlock: bool,
    pub keep_gateway: bool,
    pub protect_ports_arg: Vec<u16>,
    pub protect_ports_explicit: bool,
    pub protect_patterns_arg: Vec<String>,
    pub protect_patterns_explicit: bool,
    pub game_exe: String,
    pub game_process: String,
    pub game_path_pattern: String,
    pub restore_gap_seconds: i64,
    pub idle_seconds: i64,
    pub brightness_max: i32,
    pub idle_return_seconds: i64,
    pub recover_on_input: bool,
    pub recover_confirm_readings: i64,
    pub state_path: Option<String>,
    pub log_path: Option<String>,

    // 解析后的最终值
    pub base_dir: PathBuf,
    pub idle_log: PathBuf,
    pub game_log: PathBuf,
    pub watcher_log: PathBuf,
    pub off_file: PathBuf,
    pub state_file: PathBuf,
    pub toggle_log: PathBuf,
    pub request_file: PathBuf,
    pub apps_catalog_file: PathBuf,

    // 预设生效后的 daemonOrig*
    pub orig_keep_work_apps: bool,
    pub orig_protect_ports: Vec<u16>,
    pub orig_protect_patterns: Vec<String>,

    // 当前 profile
    pub idle_mode: bool,
    pub keep_work_apps: bool,
    pub protect_ports: Vec<u16>,
    pub protect_patterns: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            list: false,
            ensure_running: false,
            toggle: false,
            keep_work_apps_flag: false,
            kill_game_viewer: false,
            kill_face_unlock: false,
            keep_gateway: false,
            protect_ports_arg: Vec::new(),
            protect_ports_explicit: false,
            protect_patterns_arg: Vec::new(),
            protect_patterns_explicit: false,
            game_exe: r"C:\Naraka\tool\LootHoarder.exe".to_string(),
            game_process: "NarakaBladepoint".to_string(),
            game_path_pattern: r"C:\Naraka\program".to_string(),
            restore_gap_seconds: 2,
            idle_seconds: 600,
            brightness_max: 5,
            idle_return_seconds: 20,
            recover_on_input: false,
            recover_confirm_readings: 2,
            state_path: None,
            log_path: None,
            base_dir: PathBuf::from("."),
            idle_log: PathBuf::new(),
            game_log: PathBuf::new(),
            watcher_log: PathBuf::new(),
            off_file: PathBuf::new(),
            state_file: PathBuf::new(),
            toggle_log: PathBuf::new(),
            request_file: PathBuf::new(),
            apps_catalog_file: PathBuf::new(),
            orig_keep_work_apps: false,
            orig_protect_ports: Vec::new(),
            orig_protect_patterns: Vec::new(),
            idle_mode: false,
            keep_work_apps: false,
            protect_ports: Vec::new(),
            protect_patterns: Vec::new(),
        }
    }
}

fn parse_int<T: std::str::FromStr>(v: &str) -> Option<T> {
    v.trim().parse::<T>().ok()
}

fn parse_list<T: std::str::FromStr>(v: &str) -> Vec<T> {
    v.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<T>().ok())
        .collect()
}

fn parse_str_list(v: &str) -> Vec<String> {
    v.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

impl Config {
    /// 解析命令行（不含 argv[0]）。未知参数忽略（与 PowerShell 额外参数语义接近）。
    pub fn parse_args(args: &[String]) -> Config {
        let mut c = Config::default();
        let mut i = 0usize;
        while i < args.len() {
            let raw = &args[i];
            let mut name = raw
                .trim_start_matches('-')
                .trim_start_matches('/')
                .to_string();
            let mut inline_val: Option<String> = None;
            if let Some(p) = name.find([':', '=']) {
                inline_val = Some(name[p + 1..].to_string());
                name.truncate(p);
            }
            let lname = name.to_lowercase();
            let take_val = |i: &mut usize, inline: &Option<String>| -> Option<String> {
                if let Some(v) = inline {
                    return Some(v.clone());
                }
                if *i + 1 < args.len() {
                    let next = &args[*i + 1];
                    // 下一个 token 若以 - 开头，对数值参数仍尝试解析
                    *i += 1;
                    return Some(next.clone());
                }
                None
            };
            match lname.as_str() {
                "list" => c.list = true,
                "ensurerunning" => c.ensure_running = true,
                "toggle" | "manualtoggle" => c.toggle = true,
                "keepworkapps" => c.keep_work_apps_flag = true,
                "killgameviewer" => c.kill_game_viewer = true,
                "killfaceunlock" => c.kill_face_unlock = true,
                "keepgateway" => c.keep_gateway = true,
                "recoveroninput" => c.recover_on_input = true,
                "damonmode" | "daemonmode" | "idlemode" | "launchgame" | "cleanonly"
                | "norestore" | "restoreonly" | "yes" => { /* 兼容接受，守护默认行为 */ }
                "protectports" => {
                    c.protect_ports_explicit = true;
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.protect_ports_arg = parse_list::<u16>(&v);
                    }
                }
                "protectpatterns" => {
                    c.protect_patterns_explicit = true;
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.protect_patterns_arg = parse_str_list(&v);
                    }
                }
                "gameexe" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.game_exe = v;
                    }
                }
                "gameprocess" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.game_process = v;
                    }
                }
                "gamepathpattern" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.game_path_pattern = v;
                    }
                }
                "restoregapseconds" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        if let Some(n) = parse_int::<i64>(&v) {
                            c.restore_gap_seconds = n;
                        }
                    }
                }
                "idleseconds" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        if let Some(n) = parse_int::<i64>(&v) {
                            c.idle_seconds = n;
                        }
                    }
                }
                "brightnessmax" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        if let Some(n) = parse_int::<i32>(&v) {
                            c.brightness_max = n;
                        }
                    }
                }
                "idlereturnseconds" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        if let Some(n) = parse_int::<i64>(&v) {
                            c.idle_return_seconds = n;
                        }
                    }
                }
                "recoverconfirmreadings" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        if let Some(n) = parse_int::<i64>(&v) {
                            c.recover_confirm_readings = n;
                        }
                    }
                }
                "statepath" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.state_path = Some(v);
                    }
                }
                "logpath" => {
                    if let Some(v) = take_val(&mut i, &inline_val) {
                        c.log_path = Some(v);
                    }
                }
                "launchwaitseconds" | "gameexeold" => {
                    let _ = take_val(&mut i, &inline_val);
                }
                _ => {
                    // 未知参数：若下一个不以 - 开头则一并跳过
                    if inline_val.is_none() && i + 1 < args.len() && !args[i + 1].starts_with('-') {
                        i += 1;
                    }
                }
            }
            i += 1;
        }
        c
    }

    /// 预设逻辑（与 PS L124-152 等价，DaemonMode 恒为真）。
    pub fn finalize(&mut self, base_dir: PathBuf) {
        self.base_dir = base_dir.clone();
        let mut ports = if self.keep_gateway {
            vec![8787u16, 8789u16]
        } else if self.protect_ports_explicit {
            self.protect_ports_arg.clone()
        } else {
            Vec::new()
        };
        if !self.keep_gateway && self.protect_ports_explicit && ports.is_empty() {
            // 显式空数组等价 -not $ProtectPorts
            ports = Vec::new();
        }
        let mut patterns: Vec<String> = if self.keep_gateway {
            crate::lists::IDLE_PRESET_PATTERNS
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else if self.protect_patterns_explicit {
            self.protect_patterns_arg.clone()
        } else {
            Vec::new()
        };

        // DaemonMode 预设
        self.keep_work_apps_flag = true;
        if ports.is_empty() {
            ports = crate::lists::IDLE_PRESET_PORTS.to_vec();
        }
        for p in crate::lists::IDLE_PRESET_PATTERNS {
            if !patterns.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                patterns.push(p.to_string());
            }
        }
        if self.keep_gateway {
            // -KeepGateway 语义：ports/patterns 已被整体替换为网关预设
            ports = crate::lists::IDLE_PRESET_PORTS.to_vec();
            patterns = crate::lists::IDLE_PRESET_PATTERNS
                .iter()
                .map(|s| s.to_string())
                .collect();
        }

        let log_path = match &self.log_path {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => base_dir.join("naraka_idle.log"),
        };
        let state_path = match &self.state_path {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => base_dir.join("naraka_idle_state.json"),
        };
        self.idle_log = log_path;
        self.game_log = base_dir.join("naraka_boost_v2.log");
        self.watcher_log = base_dir.join("naraka_watcher.log");
        self.off_file = base_dir.join("naraka_watcher.off");
        self.state_file = state_path;
        self.toggle_log = base_dir.join("naraka_toggle.log");
        self.request_file = base_dir.join("naraka_toggle.request");
        self.apps_catalog_file = base_dir.join("naraka_apps_catalog.json");

        // 捕获 daemonOrig*（预设已生效之后的值，与 PS L1302-1304 相同）
        self.orig_keep_work_apps = self.keep_work_apps_flag;
        self.orig_protect_ports = ports.clone();
        self.orig_protect_patterns = patterns.clone();

        self.idle_mode = true;
        self.keep_work_apps = true;
        self.protect_ports = ports;
        self.protect_patterns = patterns;
    }

    pub fn set_game_profile(&mut self) {
        self.idle_mode = false;
        self.keep_work_apps = self.orig_keep_work_apps;
        self.protect_ports = self.orig_protect_ports.clone();
        self.protect_patterns = self.orig_protect_patterns.clone();
    }

    pub fn set_idle_profile(&mut self) {
        self.idle_mode = true;
        self.keep_work_apps = true;
        let mut ports = self.orig_protect_ports.clone();
        for p in crate::lists::IDLE_PRESET_PORTS {
            if !ports.contains(p) {
                ports.push(*p);
            }
        }
        let mut patterns = self.orig_protect_patterns.clone();
        for p in crate::lists::IDLE_PRESET_PATTERNS {
            if !patterns.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                patterns.push(p.to_string());
            }
        }
        self.protect_ports = ports;
        self.protect_patterns = patterns;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ps_style() {
        let args: Vec<String> = [
            "-List",
            "-IdleSeconds",
            "300",
            "-BrightnessMax:10",
            "-RecoverOnInput",
            "-StatePath",
            r"D:\x\s.json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let c = Config::parse_args(&args);
        assert!(c.list);
        assert_eq!(c.idle_seconds, 300);
        assert_eq!(c.brightness_max, 10);
        assert!(c.recover_on_input);
        assert_eq!(c.state_path.as_deref(), Some(r"D:\x\s.json"));
    }

    #[test]
    fn defaults_match_ps() {
        let mut c = Config::default();
        c.finalize(PathBuf::from(r"D:\d"));
        assert_eq!(c.idle_seconds, 600);
        assert_eq!(c.brightness_max, 5);
        assert_eq!(c.recover_confirm_readings, 2);
        assert!(!c.recover_on_input);
        assert!(c.orig_keep_work_apps);
        assert_eq!(c.orig_protect_ports, vec![8787, 8789]);
        assert_eq!(c.orig_protect_patterns.len(), 4);
        assert_eq!(c.idle_log, PathBuf::from(r"D:\d\naraka_idle.log"));
        assert_eq!(c.game_log, PathBuf::from(r"D:\d\naraka_boost_v2.log"));
        assert_eq!(c.watcher_log, PathBuf::from(r"D:\d\naraka_watcher.log"));
        assert_eq!(c.off_file, PathBuf::from(r"D:\d\naraka_watcher.off"));
        assert_eq!(c.state_file, PathBuf::from(r"D:\d\naraka_idle_state.json"));
        assert_eq!(c.toggle_log, PathBuf::from(r"D:\d\naraka_toggle.log"));
        assert_eq!(c.request_file, PathBuf::from(r"D:\d\naraka_toggle.request"));
        assert_eq!(
            c.apps_catalog_file,
            PathBuf::from(r"D:\d\naraka_apps_catalog.json")
        );
        let t = Config::parse_args(&["-Toggle".to_string()]);
        assert!(t.toggle);
        // set_game_profile 后名单与 idle 相同（orig 已含预设）
        c.set_game_profile();
        assert!(!c.idle_mode);
        assert!(c.keep_work_apps);
        assert_eq!(c.protect_ports, vec![8787, 8789]);
        assert_eq!(c.protect_patterns.len(), 4);
    }
}
