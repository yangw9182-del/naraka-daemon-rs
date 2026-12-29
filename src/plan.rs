//! 清理计划：保护集、候选进程、子孙展开、清理执行与恢复清单。
//! 逐条对应 naraka_boost_v2.ps1 的 Get-ProtectedIdSet / Get-KillPlan /
//! Expand-PlanWithDescendants / New-KillPlan / Invoke-Cleanup / Restore-Items。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use crate::config::Config;
use crate::lists::{
    is_idle_keep, is_never_kill, is_system_host, restore_arg_override, target_name_set,
};
use crate::log::{now_str, write_log};
use crate::state::{RestoreItem, StateFile};
use crate::util::{
    contains_ignore_case, dirname, file_name, get_process_exe_args, stem, test_child_process,
    ws_to_mb,
};
use crate::win::{
    close_main_window, create_process_as, full_snapshot, idle_seconds, list_start_apps,
    pids_by_base, port_listen_pids, process_exists, shell_window_pid, sleep_ms, sleep_secs,
    terminate_pid, ProcEntry,
};

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub id: u32,
    pub name: String,
    pub mb: i64,
    pub exe: String,
    pub args: String,
    pub work_dir: String,
    pub is_main: bool,
    pub parent: u32,
}

pub struct Snapshot {
    pub plan: Vec<PlanItem>,
    pub protected_names: Vec<String>,
}

fn base_of(name: &str) -> String {
    stem(name).to_string()
}

/// 查找包含子串（大小写不敏感）的起始字节位置，仅返回 ASCII 匹配位置安全用于 UTF-8 切片。
fn find_ignore_case(hay: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if h.len() < n.len() {
        return None;
    }
    for i in 0..=h.len() - n.len() {
        if crate::util::eq_ignore_ascii_case_bytes(&h[i..i + n.len()], n) {
            // 确保命中点位于字符边界（needle 为 ASCII，命中点必为 ASCII 字节，必然是边界）
            return Some(i);
        }
    }
    None
}

/// Get-ProtectedIdSet 等价。
fn protected_id_set(cfg: &Config, all: &[ProcEntry]) -> HashSet<u32> {
    let mut by_id: HashMap<u32, usize> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (idx, p) in all.iter().enumerate() {
        by_id.insert(p.pid, idx);
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let mut protect: HashSet<u32> = HashSet::new();

    // 1) 监听保护端口的进程
    for pid in port_listen_pids(&cfg.protect_ports) {
        if pid > 0 {
            protect.insert(pid);
        }
    }

    // 2) 命令行包含保护关键字的进程
    let patterns: Vec<String> = cfg
        .protect_patterns
        .iter()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .collect();
    if !patterns.is_empty() {
        for p in all {
            if p.cmd.trim().is_empty() {
                continue;
            }
            if patterns.iter().any(|pat| contains_ignore_case(&p.cmd, pat)) {
                protect.insert(p.pid);
            }
        }
    }

    // 3) BFS 展开子进程（跳过系统宿主）
    let mut queue: VecDeque<u32> = protect.iter().copied().collect();
    while let Some(cur) = queue.pop_front() {
        if let Some(kids) = children.get(&cur) {
            for &c in kids {
                if protect.contains(&c) {
                    continue;
                }
                let Some(&idx) = by_id.get(&c) else {
                    continue;
                };
                let cn = base_of(&all[idx].name);
                if is_system_host(&cn) {
                    continue;
                }
                protect.insert(c);
                queue.push_back(c);
            }
        }
    }

    // 4) 沿父进程链上溯（最多 16 层，遇到系统宿主停止）
    let roots: Vec<u32> = protect.iter().copied().collect();
    for root in roots {
        let mut cur = root;
        let mut guard = 0;
        while guard < 16 {
            let Some(&idx) = by_id.get(&cur) else {
                break;
            };
            let par = all[idx].ppid;
            if par == 0 || !by_id.contains_key(&par) {
                break;
            }
            let pidx = by_id[&par];
            let pn = base_of(&all[pidx].name);
            if is_system_host(&pn) {
                break;
            }
            protect.insert(par);
            cur = par;
            guard += 1;
        }
    }
    protect
}

/// Get-KillPlan 等价。
fn kill_plan(
    _cfg: &Config,
    name_set: &[String],
    all: &[ProcEntry],
    protected: &HashSet<u32>,
) -> Vec<PlanItem> {
    if all.is_empty() {
        return Vec::new();
    }
    let self_id = std::process::id();
    let mut by_id: HashMap<u32, usize> = HashMap::new();
    for (i, p) in all.iter().enumerate() {
        by_id.insert(p.pid, i);
    }
    let parent_of_self = by_id.get(&self_id).map(|&i| all[i].ppid).unwrap_or(0);

    let mut plan = Vec::new();
    for p in all {
        if p.name.is_empty() {
            continue;
        }
        let base = base_of(&p.name);
        let base_low = base.to_lowercase();
        if !name_set.iter().any(|n| *n == base_low) {
            continue;
        }
        if is_never_kill(&base) {
            continue;
        }
        if p.pid == self_id || p.pid == parent_of_self {
            continue;
        }
        if protected.contains(&p.pid) {
            continue;
        }

        // 祖先链检查：遇到自己 break（允许清自己拉起的进程）；
        // 祖先里有 opencode-cli.exe / OpenCode.exe 且目标是 node/python/pythonw → 跳过
        let mut skip = false;
        let mut cur = p.ppid;
        let mut guard = 0;
        while guard < 32 {
            let Some(&idx) = by_id.get(&cur) else {
                break;
            };
            let a = &all[idx];
            if a.pid == self_id {
                break;
            }
            let aname_low = a.name.to_lowercase();
            if (aname_low == "opencode-cli.exe" || aname_low == "opencode.exe")
                && (base_low == "node" || base_low == "python" || base_low == "pythonw")
            {
                skip = true;
                break;
            }
            cur = a.ppid;
            guard += 1;
        }
        if skip {
            continue;
        }

        let (exe, args) = get_process_exe_args(&p.cmd, &p.exe);
        let work_dir = if exe.is_empty() {
            String::new()
        } else {
            dirname(&exe)
        };
        plan.push(PlanItem {
            id: p.pid,
            name: base,
            mb: ws_to_mb(p.ws),
            exe,
            args,
            work_dir,
            is_main: !test_child_process(&p.cmd),
            parent: p.ppid,
        });
    }
    sort_plan(&mut plan);
    plan
}

fn sort_plan(plan: &mut Vec<PlanItem>) {
    plan.sort_by(|a, b| {
        let an = a.name.to_lowercase();
        let bn = b.name.to_lowercase();
        an.cmp(&bn).then(a.id.cmp(&b.id))
    });
}

/// Expand-PlanWithDescendants 等价。
fn expand_plan(plan: Vec<PlanItem>, all: &[ProcEntry], protected: &HashSet<u32>) -> Vec<PlanItem> {
    if plan.is_empty() {
        return Vec::new();
    }
    let mut by_id: HashMap<u32, usize> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (i, p) in all.iter().enumerate() {
        by_id.insert(p.pid, i);
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let mut have: HashSet<u32> = plan.iter().map(|p| p.id).collect();
    let mut extra: Vec<PlanItem> = Vec::new();
    let mut queue: VecDeque<u32> = plan.iter().map(|p| p.id).collect();

    while let Some(cur) = queue.pop_front() {
        let Some(kids) = children.get(&cur) else {
            continue;
        };
        for &c in kids {
            if have.contains(&c) {
                continue;
            }
            if protected.contains(&c) {
                continue;
            }
            let Some(&idx) = by_id.get(&c) else {
                continue;
            };
            let w = &all[idx];
            let base = base_of(&w.name);
            if is_never_kill(&base) || is_system_host(&base) {
                continue;
            }
            let (exe, args) = get_process_exe_args(&w.cmd, &w.exe);
            let work_dir = if exe.is_empty() {
                String::new()
            } else {
                dirname(&exe)
            };
            extra.push(PlanItem {
                id: c,
                name: base,
                mb: ws_to_mb(w.ws),
                exe,
                args,
                work_dir,
                is_main: false,
                parent: w.ppid,
            });
            have.insert(c);
            queue.push_back(c);
        }
    }
    let mut out = plan;
    out.extend(extra);
    sort_plan(&mut out);
    out
}

/// New-KillPlan 等价：取快照、算保护集、生成并展开清理计划。
pub fn new_kill_plan(cfg: &Config) -> Snapshot {
    let name_set = target_name_set(
        cfg.keep_work_apps,
        cfg.kill_game_viewer,
        cfg.kill_face_unlock,
        cfg.idle_mode,
    );
    let all = full_snapshot();
    let protected_ids = protected_id_set(cfg, &all);
    let mut names: Vec<String> = all
        .iter()
        .filter(|p| protected_ids.contains(&p.pid))
        .map(|p| base_of(&p.name))
        .collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let plan = kill_plan(cfg, &name_set, &all, &protected_ids);
    let plan = expand_plan(plan, &all, &protected_ids);
    Snapshot {
        plan,
        protected_names: names,
    }
}

/// Show-Plan 输出（-List 干跑用）。
pub fn show_plan(plan: &[PlanItem], protected_names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if !protected_names.is_empty() {
        out.push(format!("受保护（不关）: {}", protected_names.join(", ")));
        out.push(String::new());
    }
    if plan.is_empty() {
        out.push("没有找到需要关闭的后台进程。".to_string());
        return out;
    }
    // 按 Name 分组（大小写不敏感）
    let mut groups: Vec<(String, usize, i64)> = Vec::new();
    for p in plan {
        if let Some(g) = groups
            .iter_mut()
            .find(|g| g.0.eq_ignore_ascii_case(&p.name))
        {
            g.1 += 1;
            g.2 += p.mb;
        } else {
            groups.push((p.name.clone(), 1, p.mb));
        }
    }
    groups.sort_by(|a, b| b.2.cmp(&a.2));

    // Format-Table -AutoSize Name, Count, MB 近似
    let rows: Vec<(String, String, String)> = groups
        .iter()
        .map(|g| (g.0.clone(), g.1.to_string(), g.2.to_string()))
        .collect();
    let w_name = rows
        .iter()
        .map(|r| r.0.chars().count())
        .chain(std::iter::once("Name".len()))
        .max()
        .unwrap_or(4);
    let w_count = rows
        .iter()
        .map(|r| r.1.len())
        .chain(std::iter::once("Count".len()))
        .max()
        .unwrap_or(5);
    let header = format!(
        "{:<w_name$} {:<w_count$} {}",
        "Name",
        "Count",
        "MB",
        w_name = w_name,
        w_count = w_count
    );
    let dashes = format!(
        "{} {} {}",
        "-".repeat(w_name),
        "-".repeat(w_count),
        "-".repeat(2)
    );
    out.push(header);
    out.push(dashes);
    for (n, c, m) in &rows {
        out.push(format!(
            "{:<w_name$} {:<w_count$} {}",
            n,
            c,
            m,
            w_name = w_name,
            w_count = w_count
        ));
    }
    let total: i64 = groups.iter().map(|g| g.2).sum();
    out.push(format!(
        "合计可释放约 {} MB",
        crate::util::fmt_thousands(total)
    ));
    out
}

// ---------------------------------------------------------------------------
// Invoke-Cleanup
// ---------------------------------------------------------------------------

fn looks_like_proxy_app(args: &str) -> bool {
    contains_ignore_case(args, "proxy_app.py")
}

fn is_gateway_child(args: &str) -> bool {
    [
        "smart_gateway.py",
        "gateway_watchdog.py",
        "codearts_bridge.py",
    ]
    .iter()
    .any(|p| contains_ignore_case(args, p))
}

fn is_gateway_ephemeral(args: &str) -> bool {
    [
        "_sync_inventory.py",
        "browser_failover.py",
        "browser_checkin_cdp.py",
        "_pick.py",
    ]
    .iter()
    .any(|p| contains_ignore_case(args, p))
}

/// Invoke-Cleanup 等价：记录恢复清单 + 强杀计划内进程 + 清理孤立 WebView2。
pub fn invoke_cleanup(cfg: &Config, log_path: &Path, plan: &[PlanItem]) -> Vec<RestoreItem> {
    if plan.is_empty() {
        return Vec::new();
    }
    let kill_ids: HashSet<u32> = plan.iter().map(|p| p.id).collect();
    let plan_has_proxy_app = plan.iter().any(|p| looks_like_proxy_app(&p.args));

    let mut chosen: HashMap<String, PlanItem> = HashMap::new();
    for m in plan.iter().filter(|p| p.is_main) {
        if plan_has_proxy_app && is_gateway_child(&m.args) {
            continue;
        }
        if plan_has_proxy_app && is_gateway_ephemeral(&m.args) {
            write_log(
                log_path,
                "INFO",
                &format!("跳过恢复网关临时脚本: {} {}", m.name, m.args),
            );
            continue;
        }
        let key = if !m.exe.is_empty() {
            m.exe.to_lowercase()
        } else {
            format!("name:{}", m.name.to_lowercase())
        };
        let is_root = !kill_ids.contains(&m.parent);
        match chosen.get(&key) {
            None => {
                chosen.insert(key, m.clone());
            }
            Some(prev) => {
                if is_root && kill_ids.contains(&prev.parent) {
                    chosen.insert(key, m.clone());
                }
            }
        }
    }
    let mut restore_items: Vec<RestoreItem> = chosen
        .values()
        .map(|m| RestoreItem {
            name: m.name.clone(),
            exe: m.exe.clone(),
            args: m.args.clone(),
            work_dir: m.work_dir.clone(),
            mb: m.mb,
        })
        .collect();
    restore_items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let state = StateFile {
        created_at: now_str(),
        game_exe: cfg.game_exe.clone(),
        items: restore_items.clone(),
    };
    match crate::state::write_state(&cfg.state_file, &state) {
        Ok(()) => write_log(
            log_path,
            "INFO",
            &format!(
                "已记录 {} 个待恢复进程 -> {}",
                restore_items.len(),
                cfg.state_file.display()
            ),
        ),
        Err(e) => write_log(log_path, "WARN", &format!("写状态文件失败: {e}")),
    }

    let mut closed = 0usize;
    let total = plan.len();
    for p in plan {
        match terminate_pid(p.id) {
            Ok(()) => closed += 1,
            Err(msg) => write_log(
                log_path,
                "WARN",
                &format!("关闭失败 PID {} : {}", p.id, msg),
            ),
        }
    }
    write_log(log_path, "OK", &format!("已关闭 {closed}/{total} 个进程"));

    sleep_ms(800);
    // 清理被关程序遗留的孤立 WebView2
    let snap = full_snapshot();
    let live_ids: HashSet<u32> = snap.iter().map(|p| p.pid).collect();
    for w in &snap {
        if w.name.eq_ignore_ascii_case("msedgewebview2.exe") {
            let parent_alive = w.ppid != 0 && live_ids.contains(&w.ppid);
            if !parent_alive {
                if terminate_pid(w.pid).is_ok() {
                    write_log(
                        log_path,
                        "INFO",
                        &format!("清理孤立 WebView2 进程 PID {}", w.pid),
                    );
                }
            }
        }
    }
    // 把本次记录的待恢复清单并入应用目录缓存（naraka_apps_catalog.json），
    // 供“手动一键切换”即使状态文件已清空也能按名单恢复最近关过的软件。
    {
        let mut catalog = crate::state::read_catalog(&cfg.apps_catalog_file);
        for it in &restore_items {
            let key = it.name.to_lowercase();
            if let Some(pos) = catalog.iter().position(|x| x.name.to_lowercase() == key) {
                catalog[pos] = it.clone();
            } else {
                catalog.push(it.clone());
            }
        }
        crate::state::write_catalog(&cfg.apps_catalog_file, &catalog);
    }
    restore_items
}

// ---------------------------------------------------------------------------
// 恢复
// ---------------------------------------------------------------------------

/// Test-ConsoleApp：PE OptionalHeader.Subsystem == 3。
pub fn test_console_app(path: &str) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    if data.len() < 0x40 {
        return false;
    }
    let mz = u16::from_le_bytes([data[0], data[1]]);
    if mz != 0x5A4D {
        return false;
    }
    let pe_off = i32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]);
    if pe_off <= 0 || (pe_off as usize) >= data.len().saturating_sub(100) {
        return false;
    }
    let off = pe_off as usize;
    if data.len() < off + 4 {
        return false;
    }
    let sig = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
    if sig != 0x0000_4550 {
        return false;
    }
    let sub_off = off + 24 + 68;
    if data.len() < sub_off + 2 {
        return false;
    }
    let sub = u16::from_le_bytes([data[sub_off], data[sub_off + 1]]);
    sub == 3
}

/// 从包目录名提取 package family name：
/// 28017CharlesMilette.TranslucentTB_2026.4.0.0_x64__v826wp6bftszj
/// -> 28017CharlesMilette.TranslucentTB_v826wp6bftszj
fn package_family(pkg: &str) -> Option<String> {
    let idx = pkg.find("__")?;
    let before = &pkg[..idx];
    let hash = &pkg[idx + 2..];
    if hash.is_empty() {
        return None;
    }
    let name = before.split('_').next()?;
    if name.is_empty() {
        return None;
    }
    Some(format!("{name}_{hash}"))
}

fn find_windows_apps_id(name: &str, exe: &str) -> Option<String> {
    let apps = list_start_apps();
    if let Some((_, id)) = apps.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Some(id.clone());
    }
    let lower = exe.to_lowercase();
    let marker = "\\windowsapps\\";
    if let Some(pos) = lower.find(marker) {
        let rest = &exe[pos + marker.len()..];
        let pkg = rest.split('\\').next().unwrap_or("");
        if let Some(pf) = package_family(pkg) {
            let prefix = format!("{pf}!");
            if let Some((_, id)) = apps
                .iter()
                .find(|(_, app_id)| app_id.to_lowercase().starts_with(&prefix.to_lowercase()))
            {
                return Some(id.clone());
            }
            // 回退：pf!<exe 去扩展名>
            let exe_stem = stem(file_name(exe));
            if !exe_stem.is_empty() {
                return Some(format!("{pf}!{exe_stem}"));
            }
        }
    }
    None
}

/// Start-RestoreItem 等价：返回 Some(PID) 或 None（shell:AppsFolder 激活时无 PID）。
fn start_restore_item(item: &RestoreItem) -> Result<Option<u32>, String> {
    let exe = item.exe.clone();
    let mut item_args = item.args.clone();
    if let Some(ov) = restore_arg_override(&item.name) {
        item_args = ov.to_string();
    }
    let is_windows_apps = contains_ignore_case(&exe, "\\WindowsApps\\");
    if !exe.is_empty() && is_windows_apps {
        if let Some(app_id) = find_windows_apps_id(&item.name, &exe) {
            let cmd = format!("explorer.exe shell:AppsFolder\\{app_id}");
            let _ = item_args;
            // 无 PID，但给 explorer 传异常也算失败
            create_process_as(&cmd, None, false, shell_window_pid())
                .map_err(|e| format!("无法运行此命令: {e}"))?;
            return Ok(None);
        }
        // 直接启动 exe 的回退（失败后继续走普通分支，与原逻辑一致）
        let wd = if !item.work_dir.is_empty() && Path::new(&item.work_dir).exists() {
            Some(item.work_dir.as_str())
        } else {
            None
        };
        if let Ok(pid) = direct_start(&exe, "", wd, false) {
            return Ok(Some(pid));
        }
    }

    let wd = if !item.work_dir.is_empty() && Path::new(&item.work_dir).exists() {
        Some(item.work_dir.as_str())
    } else {
        None
    };
    let is_console = test_console_app(&exe);
    let pid = direct_start(&exe, &item_args, wd, is_console)?;
    Ok(Some(pid))
}

/// Start-Process 等价：直接 CreateProcessW。WindowsApps 的 exe 若被拒则返回失败信息。
fn direct_start(exe: &str, args: &str, workdir: Option<&str>, hidden: bool) -> Result<u32, String> {
    let mut cmd = format!("\"{}\"", exe);
    if !args.is_empty() {
        cmd.push(' ');
        cmd.push_str(args);
    }
    // 恢复的 GUI 应用让 explorer.exe 当父进程：不再挂在 naraka-daemon 进程树下，
    // 任务管理器/监控工具不会把它们的占用算到守护头上。隐藏启动的控制台程序仍直接挂本进程。
    let parent = if hidden { None } else { shell_window_pid() };
    create_process_as(&cmd, workdir, hidden, parent).map_err(|e| format!("无法运行此命令: {e}。"))
}

/// Restore-Items 等价：返回 (ok, fail)。
pub fn restore_items(cfg: &Config, log_path: &Path, items: &[RestoreItem]) -> (u32, u32) {
    let mut ok = 0u32;
    let mut fail = 0u32;
    if items.is_empty() {
        return (ok, fail);
    }
    for it in items {
        if it.exe.is_empty() {
            write_log(
                log_path,
                "WARN",
                &format!("跳过（没有可执行文件路径）: {}", it.name),
            );
            fail += 1;
            continue;
        }
        let is_windows_apps = contains_ignore_case(&it.exe, "\\WindowsApps\\");
        if !is_windows_apps && !Path::new(&it.exe).exists() {
            write_log(
                log_path,
                "WARN",
                &format!("跳过（可执行文件不存在）: {} {}", it.name, it.exe),
            );
            fail += 1;
            continue;
        }
        if !it.name.is_empty() && !pids_by_base(&it.name).is_empty() {
            write_log(log_path, "INFO", &format!("已在运行，跳过: {}", it.name));
            continue;
        }
        match start_restore_item(it) {
            Ok(pid_opt) => {
                if let Some(pid) = pid_opt {
                    if test_console_app(&it.exe) {
                        sleep_ms(300);
                        close_main_window(pid);
                    }
                    write_log(
                        log_path,
                        "OK",
                        &format!("已恢复: {} (PID {})", it.name, pid),
                    );
                } else {
                    write_log(log_path, "OK", &format!("已恢复: {}", it.name));
                }
                ok += 1;
            }
            Err(msg) => {
                write_log(
                    log_path,
                    "ERROR",
                    &format!("恢复失败: {} -> {}", it.name, msg),
                );
                fail += 1;
            }
        }
        sleep_secs(cfg.restore_gap_seconds.max(0) as u64);
    }
    (ok, fail)
}

/// 休眠辅助（供 daemon 使用，避免未使用导入警告）。
#[allow(dead_code)]
pub fn helpers_in_use(ip: &str) -> bool {
    find_ignore_case(ip, "x").is_some()
        && is_idle_keep("x")
        && process_exists(0)
        && idle_seconds() >= 0
}
