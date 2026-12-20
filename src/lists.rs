//! 进程名单（全部按 basename 比较，大小写不敏感），与 naraka_boost_v2.ps1 等价。

pub const KILL_ALWAYS: &[&str] = &[
    "BaiduNetdisk",
    "aDrive",
    "fdm",
    "Thunder",
    "XLServicePlatform",
    "YOUKU",
    "QQLiveService",
    "bilibili",
    "EpicGamesLauncher",
    "EpicWebHelper",
    "EALauncher",
    "EADesktop",
    "BattleNet",
    "GalaxyClient",
    "UplayWebCore",
    "MuMuNxMain",
    "MuMuNxService",
    "MuMuPlayer",
    "NemuPlayer",
    "NemuHeadless",
    "GameViewer",
    "GameViewerServer",
    "GameViewerHealthd",
    "GameViewerService",
    "Nexus",
    "Rainmeter",
    "wallpaper64",
    "wallpaper32",
    "Specinker",
    "VeryCapture",
    "e-search",
    "TranslucentTB",
    "Arke",
    "ai-work-assistant",
    "WorkBuddy",
    "ShareX",
    "ScreenToGif",
    "obs64",
    "obs32",
];

pub const KEEP_ALWAYS: &[&str] = &[
    "ZCode",
    "zcode-runtime-host",
    "MyDouyin",
    "PaviseAuto",
    "MiSmartShare",
    "MiSmartShareService",
    "MiPCAudio",
    "Lertaro.App",
    "Lertaro.Service",
];

pub const KILL_WORK_APPS: &[&str] = &["python", "pythonw", "node"];

pub const KILL_GAME_VIEWER_LIST: &[&str] = &[
    "GameViewer",
    "GameViewerServer",
    "GameViewerHealthd",
    "GameViewerService",
];

pub const KILL_FACE_UNLOCK_LIST: &[&str] = &[
    "facewinunlock-tauri",
    "facewin_unlock",
    "FaceWinUnlockWatchdog",
];

pub const IDLE_KEEP_NAMES: &[&str] = &[
    "ai-work-assistant",
    "WorkBuddy",
    "GameViewer",
    "GameViewerServer",
    "GameViewerHealthd",
    "GameViewerService",
];

pub const NEVER_KILL_BASE: &[&str] = &[
    "System",
    "Idle",
    "Registry",
    "Memory Compression",
    "Secure System",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsaiso",
    "svchost",
    "dwm",
    "explorer",
    "conhost",
    "fontdrvhost",
    "WUDFHost",
    "spoolsv",
    "SearchIndexer",
    "SearchHost",
    "StartMenuExperienceHost",
    "ShellExperienceHost",
    "TextInputHost",
    "RuntimeBroker",
    "ctfmon",
    "SecurityHealthService",
    "MsMpEng",
    "NisSrv",
    "audiodg",
    "OneApp.IGCC.WinService",
    "igfxEM",
    "igfxCUIService",
    "pwsh",
    "powershell",
    "WindowsTerminal",
    "cmd",
    "OpenCode",
    "opencode-cli",
    "NarakaBladepoint",
    "LootHoarder",
    "LauncherGame",
    "StartGame",
    "steam",
    "steamwebhelper",
    "steamservice",
];

pub const CHILD_PROCESS_MARKERS: &[&str] = &["--type=", "--utility-sub-type=", "/prefetch:"];

pub const SYSTEM_HOSTS: &[&str] = &[
    "services", "svchost", "wininit", "winlogon", "lsass", "smss", "csrss", "explorer", "System",
    "Idle", "Registry", "dwm",
];

pub const IDLE_PRESET_PORTS: &[u16] = &[8787, 8789];

pub const IDLE_PRESET_PATTERNS: &[&str] = &[
    "代理IP工具",
    "smart_gateway",
    "proxy_app",
    "gateway_watchdog",
];

/// RestoreArgOverrides：恢复时按进程名改写启动参数（arke -> --background）
pub fn restore_arg_override(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("arke") {
        Some("--background")
    } else {
        None
    }
}

pub fn is_never_kill(base: &str) -> bool {
    NEVER_KILL_BASE
        .iter()
        .chain(KEEP_ALWAYS.iter())
        .any(|x| x.eq_ignore_ascii_case(base))
}

pub fn is_system_host(name: &str) -> bool {
    SYSTEM_HOSTS.iter().any(|x| x.eq_ignore_ascii_case(name))
}

pub fn is_idle_keep(name: &str) -> bool {
    IDLE_KEEP_NAMES.iter().any(|x| x.eq_ignore_ascii_case(name))
}

/// Get-TargetNameSet 等价：返回小写化的 basename 集合。
pub fn target_name_set(
    keep_work_apps: bool,
    kill_game_viewer: bool,
    kill_face_unlock: bool,
    idle_mode: bool,
) -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    let mut push = |name: &str| {
        let low = name.to_lowercase();
        if !set.contains(&low) {
            set.push(low);
        }
    };
    for x in KILL_ALWAYS {
        push(x);
    }
    if !keep_work_apps {
        for x in KILL_WORK_APPS {
            push(x);
        }
    }
    if kill_game_viewer {
        for x in KILL_GAME_VIEWER_LIST {
            push(x);
        }
    }
    if kill_face_unlock {
        for x in KILL_FACE_UNLOCK_LIST {
            push(x);
        }
    }
    if idle_mode {
        set.retain(|x| !is_idle_keep(x));
    }
    set
}
