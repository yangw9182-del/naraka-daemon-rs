//! 永劫无间后台守护（单进程：游戏会话清理/恢复 + 低亮度空闲清理/恢复）
//! 等价改写自 naraka_boost_v2.ps1 的 -DaemonMode（PowerShell 5.1）。
//! 本机只做 cargo check/test/clippy/fmt；发布 exe 由 GitHub Actions 构建。

mod config;
mod lists;
mod log;
mod plan;
mod state;
mod util;
mod win;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use config::Config;
use log::{bri_num_text, bri_text, write_log};
use state::RestoreItem;
use win::Brightness;

#[derive(Clone, Copy, Debug, PartialEq)]
enum LogTarget {
    Idle,
    Game,
}

struct Daemon {
    cfg: Config,
    log_target: LogTarget,
    brightness: Brightness,
    /// 主循环每轮只刷新一次进程快照，游戏检测/自愈判定都复用它（避免重复 NtQuerySystemInformation + 堆分配）
    snapshot: win::SnapshotCache,
    cleaned: Vec<RestoreItem>,
    bks_after: i64,
    next_trim_at: Instant,
    last_heartbeat_at: Instant,
    next_bri_check_at: Option<Instant>, // None == DateTime.MinValue（已过期）
    last_bri_now: Option<i32>,
    game_seen: bool,
    last_session_pid: u32,
    off_logged: bool,
    dm_last_ignored_pid: u32,
}

impl Daemon {
    fn current_log(&self) -> PathBuf {
        match self.log_target {
            LogTarget::Idle => self.cfg.idle_log.clone(),
            LogTarget::Game => self.cfg.game_log.clone(),
        }
    }

    fn log(&self, level: &str, msg: &str) {
        write_log(&self.current_log(), level, msg);
    }

    fn watcher_log(&self, level: &str, msg: &str) {
        write_log(&self.cfg.watcher_log, level, msg);
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn age_hours_since_created(created_at: &str) -> Option<f64> {
    let naive =
        chrono::NaiveDateTime::parse_from_str(created_at.trim(), "%Y-%m-%d %H:%M:%S").ok()?;
    let created = naive.and_local_timezone(chrono::Local).single()?;
    let now = chrono::Local::now();
    Some((now - created).num_milliseconds() as f64 / 3_600_000.0)
}

/// -EnsureRunning 轻量看门狗（由计划任务每 5 分钟触发一次，经 wscript 隐藏启动）：
/// 只做 OpenMutexW + WaitForSingleObject(0) + CloseHandle 探测单实例互斥体，
/// 不创建对象、不枚举进程（仅互斥体打不开时兜底）、不写日志；
/// 守护还活着就毫秒级退出；只有确认守护不在时才隐藏拉起守护并记一条日志。
fn ensure_running(cfg: &Config) -> i32 {
    win::suppress_error_ui();
    win::hide_own_console();
    let (need_start, probe_err) = match win::mutex_state(win::DAEMON_MUTEX) {
        win::MutexState::Held => (false, 0u32),
        win::MutexState::NotHeld => (true, 0),
        // 互斥体打不开（例如权限受限）：退而看有没有 naraka-daemon 进程，避免误判重复拉起
        win::MutexState::Unknown(code) => {
            (!win::other_process_with_base_exists("naraka-daemon"), code)
        }
    };
    if !need_start {
        return 0;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            write_log(
                &cfg.watcher_log,
                "ERROR",
                &format!("看门狗：取自身路径失败: {e}"),
            );
            return 1;
        }
    };
    let extra = if probe_err != 0 {
        format!("（互斥体探测错误 {probe_err}）")
    } else {
        String::new()
    };
    // 优先走开机自启 vbs（wscript 隐藏拉起，参数与开机自启完全一致）；vbs 缺失再直接隐藏启动 exe。
    let startup_dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("Microsoft\\Windows\\Start Menu\\Programs\\Startup"));
    let vbs = startup_dir.map(|d| d.join("naraka-boost-watcher.vbs"));
    let mut result: Result<(), String> = Err("未尝试拉起".to_string());
    if let Some(vbs_path) = vbs {
        if vbs_path.exists() {
            let cmdline = format!(
                "wscript.exe //B //Nologo \"{}\"",
                vbs_path.to_string_lossy()
            );
            result = win::create_process(&cmdline, None, true).map(|_| ());
        }
    }
    if result.is_err() {
        let cmdline = format!(
            "\"{}\" -IdleSeconds {} -BrightnessMax {} -IdleReturnSeconds {}",
            exe.to_string_lossy(),
            cfg.idle_seconds,
            cfg.brightness_max,
            cfg.idle_return_seconds
        );
        let wd = exe.parent().and_then(|p| p.to_str());
        result = win::create_process(&cmdline, wd, true).map(|_| ());
    }
    match result {
        Ok(()) => {
            write_log(
                &cfg.watcher_log,
                "WARN",
                &format!("看门狗：未检测到守护在运行{extra}，已重新拉起守护。"),
            );
            0
        }
        Err(msg) => {
            write_log(
                &cfg.watcher_log,
                "ERROR",
                &format!("看门狗：拉起守护失败: {msg}"),
            );
            1
        }
    }
}

fn run_daemon(cfg: Config) -> i32 {
    win::com_init();
    win::suppress_error_ui();
    win::hide_own_console();
    win::set_own_below_normal();

    let mut cfg = cfg;
    cfg.set_idle_profile();

    // -List 干跑：不占互斥体、不改文件、不写日志
    if cfg.list {
        let snap = plan::new_kill_plan(&cfg);
        println!("单进程守护 -List 干跑（以下为当前空闲清理会关闭的进程）：");
        for line in plan::show_plan(&snap.plan, &snap.protected_names) {
            println!("{line}");
        }
        println!();
        println!("保留（不关）: {}", lists::IDLE_KEEP_NAMES.join(", "));
        println!("保留（不关）: 8787 / 8789 网关 / python / node");
        println!();
        println!(
            "空闲触发条件：无输入 ≥ {} 秒 且 亮度 ≤ {}（两者同时成立）",
            cfg.idle_seconds, cfg.brightness_max
        );
        println!(
            "游戏触发：检测到 {}（路径含 {}）后切到游戏名单清理（关 8787 网关 / ai-work-assistant / UU 远程 / python / node）",
            cfg.game_process, cfg.game_path_pattern
        );
        println!("（-List 模式，未做任何修改）");
        return 0;
    }

    // 单实例互斥体
    let mutex = win::acquire_mutex(win::DAEMON_MUTEX);
    if mutex.is_none() {
        write_log(&cfg.idle_log, "WARN", "已有单进程守护在运行，本实例退出。");
        return 0;
    }

    write_log(
        &cfg.watcher_log,
        "OK",
        &format!(
            "单进程守护启动：游戏监视 轮询=4s 路径需含={} + 低亮度空闲清理（空闲≥{}s 且 亮度≤{}%，保留网关/AI/UU远程/python/node）",
            cfg.game_path_pattern, cfg.idle_seconds, cfg.brightness_max
        ),
    );
    write_log(
        &cfg.idle_log,
        "OK",
        &format!(
            "空闲模式启动：无输入 ≥ {} 秒 且 亮度 ≤ {} 时清理；亮度回升就还原（单进程守护）",
            cfg.idle_seconds, cfg.brightness_max
        ),
    );

    // 等价 PS 的 WMI 事件注册失败回退轮询分支（本版不注册 WMI 事件，一律轮询）
    write_log(
        &cfg.idle_log,
        "WARN",
        "亮度事件注册失败，退回轮询: Rust 版不注册 WMI 事件，采用 4 秒轮询 + 30 秒真实亮度复核",
    );

    let mut d = Daemon {
        cfg,
        log_target: LogTarget::Idle,
        brightness: Brightness::new(),
        snapshot: win::SnapshotCache::new(),
        cleaned: Vec::new(),
        bks_after: 0,
        next_trim_at: Instant::now() + Duration::from_secs(600),
        last_heartbeat_at: Instant::now(),
        next_bri_check_at: None,
        last_bri_now: None,
        game_seen: false,
        last_session_pid: 0,
        off_logged: false,
        dm_last_ignored_pid: 0,
    };

    // 重启接手：24h 内未恢复的状态继续等亮度回升
    if d.cfg.state_file.exists() {
        if let Some(st) = state::read_state(&d.cfg.state_file) {
            if let Some(hours) = age_hours_since_created(&st.created_at) {
                if hours < 24.0 && !st.items.is_empty() {
                    d.cleaned = st.items.clone();
                    let msg = format!(
                        "接手上一次未恢复的 {} 个进程（记录于 {}），继续等亮度回升",
                        d.cleaned.len(),
                        st.created_at
                    );
                    d.log("INFO", &msg);
                }
            }
        }
    }

    loop {
        // 1) 暂停开关
        if d.cfg.off_file.exists() {
            if !d.off_logged {
                d.watcher_log("WARN", "检测到 naraka_watcher.off，暂停监视与空闲清理。");
                d.off_logged = true;
            }
            win::sleep_secs(10);
            continue;
        }
        d.off_logged = false;

        // 2) 每 10 分钟收缩工作集
        if Instant::now() >= d.next_trim_at {
            win::trim_working_set();
            d.next_trim_at = Instant::now() + Duration::from_secs(600);
        }

        // 3) 游戏检测（本轮只刷新一次进程快照，后续复用）
        d.snapshot.refresh();
        if let Some(game_pid) = get_game_proc(&mut d) {
            d.game_seen = true;
            if game_pid != d.last_session_pid {
                let gd_pid = game_pid;
                d.watcher_log(
                    "OK",
                    &format!(
                        "守护：检测到游戏 {} PID {}，等 3 秒后接管…",
                        d.cfg.game_process, gd_pid
                    ),
                );
                win::sleep_secs(3);
                if !win::process_exists(gd_pid) {
                    d.watcher_log(
                        "WARN",
                        &format!("游戏 PID {} 在等待期间已退出，跳过本次。", gd_pid),
                    );
                    continue;
                }
                d.last_session_pid = gd_pid;

                if !d.cleaned.is_empty() {
                    d.log(
                        "INFO",
                        "游戏已启动，先把空闲清理关掉的进程恢复，交给游戏会话处理。",
                    );
                    let items = std::mem::take(&mut d.cleaned);
                    let (ok, fail) = plan::restore_items(&d.cfg, &d.current_log(), &items);
                    d.log("INFO", &format!("恢复完成：成功 {ok}，失败 {fail}"));
                    state::clear_idle_state(&d.cfg.state_file);
                    d.bks_after = 0;
                }

                let sess_clock = Instant::now();
                let mut play_min = 0.0f64;
                let mut restore_items: Vec<RestoreItem> = Vec::new();
                let log_before = d.log_target;
                d.log_target = LogTarget::Game;
                d.cfg.set_game_profile();

                // 游戏会话主体（PS try/catch/finally）
                let session_res: Result<(), String> = (|| {
                    d.log(
                        "OK",
                        &format!("游戏会话接管（游戏 PID {}），清理后台…", gd_pid),
                    );
                    let snap = plan::new_kill_plan(&d.cfg);
                    if !snap.plan.is_empty() {
                        restore_items = plan::invoke_cleanup(&d.cfg, &d.current_log(), &snap.plan);
                    } else {
                        d.log("WARN", "没有需要关闭的后台进程。");
                    }

                    // 提升游戏优先级
                    win::sleep_secs(6);
                    let mut last_err: Option<String> = None;
                    for pid in win::pids_by_base(&d.cfg.game_process) {
                        match win::set_process_high(pid) {
                            Ok(()) => {
                                let pname =
                                    proc_name_of(pid).unwrap_or_else(|| d.cfg.game_process.clone());
                                d.log("OK", &format!("已把 {pname} (PID {pid}) 优先级设为 High"));
                            }
                            Err(e) => {
                                last_err = Some(e);
                            }
                        }
                    }
                    if let Some(e) = last_err {
                        d.log("WARN", &format!("设置优先级失败: {e}"));
                    }

                    // 等游戏退出：连续 3 次（约 15 秒）看不到进程才算退出
                    let mut idle_checks = 0;
                    loop {
                        let live = win::pids_by_base(&d.cfg.game_process);
                        if live.is_empty() {
                            idle_checks += 1;
                            if idle_checks >= 3 {
                                break;
                            }
                            win::sleep_secs(5);
                        } else {
                            idle_checks = 0;
                            if win::wait_pid_exit(live[0], 5000).is_err() {
                                win::sleep_secs(5);
                            }
                        }
                    }
                    play_min = util::round1(sess_clock.elapsed().as_secs_f64() / 60.0);
                    d.log(
                        "OK",
                        &format!(
                            "游戏已退出（本次会话约 {} 分钟）",
                            util::fmt_ps_number(play_min)
                        ),
                    );

                    if !restore_items.is_empty() {
                        win::sleep_secs(3);
                        let items = restore_items.clone();
                        let (ok, fail) = plan::restore_items(&d.cfg, &d.current_log(), &items);
                        let lvl = if fail == 0 { "OK" } else { "WARN" };
                        d.log(lvl, &format!("恢复完成：成功 {ok}，失败 {fail}"));
                    } else {
                        d.log("INFO", "没有需要恢复的进程。");
                    }
                    restore_items.clear();
                    // 游戏会话结束后清空状态文件（清理时写入的待恢复清单已完成恢复，不再残留）
                    state::clear_idle_state(&d.cfg.state_file);
                    win::trim_working_set();
                    Ok(())
                })();

                if let Err(e) = session_res {
                    d.log("ERROR", &format!("游戏会话处理异常: {e}"));
                }
                // finally
                d.cfg.set_idle_profile();
                d.log_target = log_before;
                d.game_seen = false;
                d.last_session_pid = 0;
                d.cleaned.clear();
                d.bks_after = 0;

                d.watcher_log(
                    "OK",
                    &format!(
                        "游戏会话结束（耗时 {} 分钟），游戏已退出，监视中…",
                        util::fmt_ps_number(play_min)
                    ),
                );
                win::sleep_secs(2);
                continue;
            }
        } else if d.game_seen {
            d.watcher_log("INFO", "游戏已退出，监视中…");
            d.game_seen = false;
            d.last_session_pid = 0;
        }

        // 4) 低亮度空闲清理
        let idle = win::idle_seconds();
        if d.cleaned.is_empty() {
            if idle >= d.cfg.idle_seconds {
                let bri_idle = d.brightness.get(false);
                let should = bri_idle.map(|b| b <= d.cfg.brightness_max).unwrap_or(false);
                if should {
                    d.cfg.set_idle_profile();
                    d.log(
                        "OK",
                        &format!("触发清理：空闲 {}s，亮度 {}", idle, bri_text(bri_idle)),
                    );
                    let snap = plan::new_kill_plan(&d.cfg);
                    if !snap.plan.is_empty() {
                        let cleaned = plan::invoke_cleanup(&d.cfg, &d.current_log(), &snap.plan);
                        d.cleaned = cleaned;
                    } else {
                        d.log("INFO", "没有需要关闭的后台进程。");
                        d.cleaned.clear();
                    }
                    win::trim_working_set();
                    d.bks_after = 0;
                    d.last_bri_now = bri_idle;
                    d.next_bri_check_at = Some(Instant::now() + Duration::from_secs(30));
                }
            }
            win::sleep_secs(4);
            continue;
        }

        // 5) 自愈：记录里的进程其实都已在运行 → 清空等待状态
        let alive = d.snapshot.alive_any(&d.cleaned);
        if alive >= d.cleaned.len() {
            let n = d.cleaned.len();
            d.log(
                "INFO",
                &format!("待恢复的 {n} 项已全部在运行，清空等待状态，继续监视。"),
            );
            d.cleaned.clear();
            state::clear_idle_state(&d.cfg.state_file);
            d.bks_after = 0;
            win::sleep_secs(4);
            continue;
        }

        // 6) 等人回来：轮询回退分支（无事件源）；每 30 秒真实读一次亮度
        win::sleep_secs(4);
        let due = match d.next_bri_check_at {
            None => true,
            Some(t) => Instant::now() >= t,
        };
        if due {
            d.next_bri_check_at = Some(Instant::now() + Duration::from_secs(30));
            let mut bri_now = d.brightness.get(true);
            d.last_bri_now = bri_now;
            let mut bright_back = matches!(bri_now, Some(b) if b > d.cfg.brightness_max);
            if bright_back && d.cfg.recover_confirm_readings > 1 {
                let mut confirm = 1i64;
                while confirm < d.cfg.recover_confirm_readings {
                    win::sleep_secs(5);
                    let re = d.brightness.get(true);
                    match re {
                        Some(v) if v > d.cfg.brightness_max => {
                            bri_now = Some(v);
                            confirm += 1;
                        }
                        _ => {
                            d.log(
                                "INFO",
                                &format!("亮度复核未通过（读到 {}），继续等待。", bri_text(re)),
                            );
                            bright_back = false;
                            break;
                        }
                    }
                }
            }
            if bright_back {
                let n = d.cleaned.len();
                d.log(
                    "OK",
                    &format!(
                        "检测到亮度回升到 {}%（空闲 {}s，连续 {} 次复核通过），判定人回来了，开始恢复 {} 个进程…",
                        bri_num_text(bri_now),
                        idle,
                        d.cfg.recover_confirm_readings,
                        n
                    ),
                );
                let items = std::mem::take(&mut d.cleaned);
                let (ok, fail) = plan::restore_items(&d.cfg, &d.current_log(), &items);
                let lvl = if fail == 0 { "OK" } else { "WARN" };
                d.log(lvl, &format!("恢复完成：成功 {ok}，失败 {fail}"));
                state::clear_idle_state(&d.cfg.state_file);
                d.bks_after = 0;
                win::trim_working_set();
                win::sleep_secs(5);
                continue;
            }
        }

        // 7) 兜底（可选 -RecoverOnInput，默认关闭）
        if d.cfg.recover_on_input && idle < d.cfg.idle_return_seconds {
            d.bks_after += 4;
            if d.bks_after >= d.cfg.idle_return_seconds {
                let n = d.cleaned.len();
                d.log(
                    "OK",
                    &format!(
                        "检测到有人回来（空闲 {}s，亮度 {}），开始恢复 {} 个进程…",
                        idle,
                        bri_text(d.last_bri_now),
                        n
                    ),
                );
                let items = std::mem::take(&mut d.cleaned);
                let (ok, fail) = plan::restore_items(&d.cfg, &d.current_log(), &items);
                let lvl = if fail == 0 { "OK" } else { "WARN" };
                d.log(lvl, &format!("恢复完成：成功 {ok}，失败 {fail}"));
                state::clear_idle_state(&d.cfg.state_file);
                d.bks_after = 0;
                win::sleep_secs(5);
                continue;
            }
        } else {
            d.bks_after = 0;
        }

        // 8) 心跳（10 分钟）
        if d.last_heartbeat_at.elapsed() >= Duration::from_secs(600) {
            let n = d.cleaned.len();
            d.log(
                "INFO",
                &format!(
                    "等待亮度回升中…（空闲 {}s，当前亮度 {}，待恢复 {} 项）",
                    idle,
                    bri_text(d.last_bri_now),
                    n
                ),
            );
            d.last_heartbeat_at = Instant::now();
        }
    }
}

fn proc_name_of(pid: u32) -> Option<String> {
    let exe = win::query_exe(pid);
    if exe.is_empty() {
        None
    } else {
        Some(util::stem(util::file_name(&exe)).to_string())
    }
}

/// Get-GameProc 等价：按名匹配游戏进程 + 路径须含 GamePathPattern（读不到路径视为命中）。
fn get_game_proc(d: &mut Daemon) -> Option<u32> {
    let pids = d.snapshot.pids_by_base(&d.cfg.game_process);
    for pid in pids {
        let path = win::query_exe(pid);
        if !d.cfg.game_path_pattern.is_empty()
            && !path.is_empty()
            && !util::contains_ignore_case(&path, &d.cfg.game_path_pattern)
        {
            if d.dm_last_ignored_pid != pid {
                d.watcher_log(
                    "WARN",
                    &format!(
                        "忽略同名进程 PID {}（路径 {} 不在 {}）",
                        pid, path, d.cfg.game_path_pattern
                    ),
                );
                d.dm_last_ignored_pid = pid;
            }
            continue;
        }
        return Some(pid);
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = Config::parse_args(&args);
    cfg.finalize(exe_dir());
    let code = if cfg.ensure_running {
        // 看门狗模式：参数里没带 -IdleSeconds 等时 cfg 里已是默认值 600/5/20；
        // 但若带了 -IdleSeconds 等参数，只看 cfg 字段（与 -List 不冲突：不会进 run_daemon）
        ensure_running(&cfg)
    } else {
        run_daemon(cfg)
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn list_dry_run_snapshot() {
        let mut cfg = Config::parse_args(&["-List".to_string()]);
        cfg.finalize(exe_dir());
        cfg.set_idle_profile();
        let snap = plan::new_kill_plan(&cfg);
        println!("protected_names={:?}", snap.protected_names);
        println!("plan_count={}", snap.plan.len());
        for line in plan::show_plan(&snap.plan, &snap.protected_names) {
            println!("{line}");
        }
        for p in &snap.plan {
            println!(
                "  id={} name={} parent={} is_main={} mb={} exe={} args={}",
                p.id, p.name, p.parent, p.is_main, p.mb, p.exe, p.args
            );
        }
    }
}
