//! Win32 / COM / WMI / Shell 封装。全部调用集中在单线程主循环里。

use std::cell::RefCell;
use std::ffi::c_void;
use std::time::Instant;

use windows::core::{Interface, BOOL, BSTR, PCWSTR, PWSTR};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP_STATE_LISTEN, TCP_TABLE_OWNER_PID_ALL,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IBindCtx, IDispatch, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Console::{FreeConsole, GetConsoleWindow};
use windows::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
    THREAD_ERROR_MODE,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    InitializeProcThreadAttributeList, OpenEventW, OpenMutexW, OpenProcess,
    QueryFullProcessImageNameW, SetEvent, SetPriorityClass, Sleep, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject, BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
    EVENT_MODIFY_STATE, EXTENDED_STARTUPINFO_PRESENT, HIGH_PRIORITY_CLASS,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATE_PROCESS, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_TERMINATE, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    STARTF_USESHOWWINDOW, STARTUPINFOEXW, STARTUPINFOW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::System::Variant::{VariantClear, VARIANT};
use windows::Win32::System::Wmi::{ISWbemLocator, ISWbemServices, SWbemLocator};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
    SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetShellWindow, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, ShowWindow, GW_OWNER, SW_HIDE, WM_CLOSE,
};

use crate::util::{file_name, stem};

#[derive(Clone, Debug, Default)]
pub struct BasicProc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub ws: u64,
}

#[derive(Clone, Debug)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub exe: String,
    pub cmd: String,
    pub ws: u64,
}

unsafe fn read_u16(p: *const u8) -> u16 {
    (p as *const u16).read_unaligned()
}
unsafe fn read_u32(p: *const u8) -> u32 {
    (p as *const u32).read_unaligned()
}
unsafe fn read_usize(p: *const u8) -> usize {
    (p as *const usize).read_unaligned()
}

/// 用调用方提供的 scratch 缓冲填充进程快照（看门狗/守护复用同一块内存，避免每次新开堆）。
/// `initial_size` 为首次尝试的字节数；返回实际占用的字节数（失败返回 0）。
/// 复用 `out` 里已有条目（保留其 String 容量），避免每轮为每个进程重新分配名字。
pub fn fill_basic_snapshot(
    buf: &mut Vec<u64>,
    out: &mut Vec<BasicProc>,
    initial_size: usize,
) -> usize {
    unsafe {
        let mut size: usize = initial_size.max(64 * 1024);
        for _ in 0..6 {
            let words = size.div_ceil(8);
            if buf.len() < words {
                buf.resize(words, 0);
            }
            let bytes_len = words * 8;
            let mut ret: u32 = 0;
            let status = NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr() as *mut c_void,
                bytes_len as u32,
                &mut ret,
            );
            if status.0 < 0 {
                let want = (ret as usize).saturating_add(65536);
                size = if want > bytes_len {
                    want
                } else {
                    bytes_len * 2
                };
                continue;
            }
            // ret 返回实际需要的字节数（成功时可能为 0），据此裁剪下次的初始大小
            let used = if (ret as usize) > 64 * 1024 && (ret as usize) <= bytes_len {
                ret as usize
            } else {
                bytes_len.min(256 * 1024)
            };
            let base = buf.as_ptr() as *const u8;
            let mut off: usize = 0;
            let mut idx: usize = 0;
            loop {
                if off + 160 > bytes_len {
                    break;
                }
                let p = base.add(off);
                let next = read_u32(p);
                let name_len = read_u16(p.add(56)) as usize;
                let name_ptr = (p.add(64) as *const *const u16).read_unaligned();
                let pid = read_usize(p.add(80)) as u32;
                let ppid = read_usize(p.add(88)) as u32;
                let ws = read_usize(p.add(144)) as u64;
                if idx < out.len() {
                    let proc = &mut out[idx];
                    proc.pid = pid;
                    proc.ppid = ppid;
                    proc.ws = ws;
                    proc.name.clear();
                    if name_len > 0 && !name_ptr.is_null() {
                        let sl = std::slice::from_raw_parts(name_ptr, name_len / 2);
                        for ch in char::decode_utf16(sl.iter().copied()) {
                            proc.name.push(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
                        }
                    }
                } else {
                    let mut name = String::new();
                    if name_len > 0 && !name_ptr.is_null() {
                        let sl = std::slice::from_raw_parts(name_ptr, name_len / 2);
                        name = String::from_utf16_lossy(sl);
                    }
                    out.push(BasicProc {
                        pid,
                        ppid,
                        name,
                        ws,
                    });
                }
                idx += 1;
                if next == 0 {
                    break;
                }
                off = match off.checked_add(next as usize) {
                    Some(v) => v,
                    None => break,
                };
                if off >= bytes_len {
                    break;
                }
            }
            out.truncate(idx);
            return used;
        }
        0
    }
}

/// 可复用的进程快照缓存：同一块 NtQuerySystemInformation 缓冲 + 同一组 BasicProc，
/// 每轮只做必要的一次枚举，后续匹配都在内存里完成，不再重复进内核/分配。
pub struct SnapshotCache {
    buf: Vec<u64>,
    hint: usize,
    pub procs: Vec<BasicProc>,
}

impl Default for SnapshotCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotCache {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            hint: 256 * 1024,
            procs: Vec::new(),
        }
    }

    pub fn refresh(&mut self) {
        let used = fill_basic_snapshot(&mut self.buf, &mut self.procs, self.hint.max(64 * 1024));
        if used > 0 {
            self.hint = used.clamp(64 * 1024, 1024 * 1024);
        }
    }

    pub fn pids_by_base(&self, base: &str) -> Vec<u32> {
        self.procs
            .iter()
            .filter(|b| stem(&b.name).eq_ignore_ascii_case(base))
            .map(|b| b.pid)
            .collect()
    }

    pub fn has_pid(&self, pid: u32) -> bool {
        self.procs.iter().any(|b| b.pid == pid)
    }

    /// 当前快照里是否有名为 `<base>.exe` 的进程（手动切换判断名单软件是否在运行用）。
    pub fn has_base(&self, base: &str) -> bool {
        self.procs
            .iter()
            .any(|b| stem(&b.name).eq_ignore_ascii_case(base))
    }

    pub fn other_with_base(&self, base: &str, exclude_pid: u32) -> bool {
        self.procs
            .iter()
            .any(|b| b.pid != exclude_pid && stem(&b.name).eq_ignore_ascii_case(base))
    }

    /// 统计 items 里哪些进程名当前有进程在跑（全部用同一份快照判定，不再逐个重新枚举）。
    pub fn alive_any(&self, items: &[crate::state::RestoreItem]) -> usize {
        let mut count = 0usize;
        for it in items {
            if it.name.is_empty() {
                continue;
            }
            let base = stem(&it.name);
            if self
                .procs
                .iter()
                .any(|b| stem(&b.name).eq_ignore_ascii_case(base))
            {
                count += 1;
            }
        }
        count
    }
}

thread_local! {
    static SNAP_CACHE: RefCell<SnapshotCache> = RefCell::new(SnapshotCache::new());
}

/// 在复用的线程内快照缓存上刷新一次并执行闭包（供非主循环路径与单测使用）。
fn with_snapshot<R>(f: impl FnOnce(&SnapshotCache) -> R) -> R {
    SNAP_CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.refresh();
        f(&c)
    })
}

thread_local! {
    static EXE_BUF: RefCell<Vec<u16>> = RefCell::new(vec![0u16; 4096]);
    static CMD_BUF: RefCell<Vec<u64>> = RefCell::new(vec![0u64; 4096]);
}

unsafe fn query_exe_handle(h: HANDLE) -> String {
    EXE_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        loop {
            let mut size = buf.len() as u32;
            match QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            ) {
                Ok(()) => return String::from_utf16_lossy(&buf[..size as usize]),
                Err(_) => {
                    // 缓冲不够时扩大一次再试（常规路径 4K 足够，不会走到这里）
                    if buf.len() < 32768 {
                        buf.resize(32768, 0);
                        continue;
                    }
                    return String::new();
                }
            }
        }
    })
}

unsafe fn query_cmd_handle(h: HANDLE) -> String {
    CMD_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let mut size: usize = 32768;
        for _ in 0..3 {
            let words = size.div_ceil(8);
            if buf.len() < words {
                buf.resize(words, 0);
            }
            let bytes_len = words * 8;
            let mut ret: u32 = 0;
            let status = NtQueryInformationProcess(
                h,
                ProcessCommandLineInformation,
                buf.as_mut_ptr() as *mut c_void,
                bytes_len as u32,
                &mut ret,
            );
            if status.0 < 0 {
                if (ret as usize) > bytes_len {
                    size = (ret as usize) + 64;
                    continue;
                }
                if bytes_len < 65536 {
                    size = bytes_len + 4096;
                    continue;
                }
                return String::new();
            }
            let p = buf.as_ptr() as *const u8;
            let length = read_u16(p) as usize;
            let ptr = (p.add(8) as *const *const u16).read_unaligned();
            if length == 0 || ptr.is_null() {
                return String::new();
            }
            let sl = std::slice::from_raw_parts(ptr, length / 2);
            return String::from_utf16_lossy(sl);
        }
        String::new()
    })
}

/// 查询单个进程的 (exe 全路径, 命令行)。
pub fn query_proc_strings(pid: u32) -> (String, String) {
    unsafe {
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(_) => return (String::new(), String::new()),
        };
        let exe = query_exe_handle(h);
        let cmd = query_cmd_handle(h);
        let _ = CloseHandle(h);
        (exe, cmd)
    }
}

/// 只查 exe 路径（游戏检测用）。
pub fn query_exe(pid: u32) -> String {
    unsafe {
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(_) => return String::new(),
        };
        let exe = query_exe_handle(h);
        let _ = CloseHandle(h);
        exe
    }
}

/// 全量进程快照（等价 Win32_Process：ProcessId/ParentProcessId/Name/ExecutablePath/CommandLine/WorkingSet）。
/// 只在清理/恢复等低频路径使用；基础列表复用线程内快照缓存，不额外分配 1MB。
pub fn full_snapshot() -> Vec<ProcEntry> {
    let basic = with_snapshot(|s| s.procs.clone());
    basic
        .into_iter()
        .map(|b| {
            let (exe, cmd) = query_proc_strings(b.pid);
            let mut name = b.name;
            if name.is_empty() {
                match b.pid {
                    0 => name = "Idle".to_string(),
                    4 => name = "System".to_string(),
                    _ => {
                        if !exe.is_empty() {
                            name = file_name(&exe).to_string();
                        }
                    }
                }
            }
            ProcEntry {
                pid: b.pid,
                ppid: b.ppid,
                name,
                exe,
                cmd,
                ws: b.ws,
            }
        })
        .collect()
}

/// 按进程名（去扩展名、忽略大小写）列出进程。
pub fn pids_by_base(base: &str) -> Vec<u32> {
    with_snapshot(|s| s.pids_by_base(base))
}

pub fn process_exists(pid: u32) -> bool {
    with_snapshot(|s| s.has_pid(pid))
}

/// Get-PortListenPid 等价：返回在指定端口 LISTEN 的进程 PID。
pub fn port_listen_pids(ports: &[u16]) -> Vec<u32> {
    if ports.is_empty() {
        return Vec::new();
    }
    unsafe {
        let mut size: u32 = 0;
        let rc = GetExtendedTcpTable(None, &mut size, false, 2, TCP_TABLE_OWNER_PID_ALL, 0);
        if rc != 0 && rc != ERROR_INSUFFICIENT_BUFFER.0 {
            return Vec::new();
        }
        if size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let rc = GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            2,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if rc != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        if buf.len() < 4 {
            return out;
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        for i in 0..count {
            let off = 4 + i * 24;
            if off + 24 > buf.len() {
                break;
            }
            let state = u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap());
            if state != MIB_TCP_STATE_LISTEN.0 as u32 {
                continue;
            }
            let local_port = u32::from_ne_bytes(buf[off + 8..off + 12].try_into().unwrap());
            let host_port = ((local_port & 0xFF) << 8) | ((local_port >> 8) & 0xFF);
            let owning_pid = u32::from_ne_bytes(buf[off + 20..off + 24].try_into().unwrap());
            if owning_pid > 0 && ports.iter().any(|p| *p as u32 == host_port) {
                out.push(owning_pid);
            }
        }
        out
    }
}

/// 单实例守护互斥体名（主守护持有；-EnsureRunning 看门狗只探测它）。
pub const DAEMON_MUTEX: &str = "Global\\NarakaBoostDaemon_v1";

pub enum MutexState {
    /// 有存活实例持有它
    Held,
    /// 对象不存在（或无人持有）——守护不在
    NotHeld,
    /// 打不开（拒绝访问等），不能据此判断
    Unknown(u32),
}

/// 轻量探测命名互斥体是否正被持有：只做 OpenMutexW + WaitForSingleObject(0) + CloseHandle。
/// 不创建对象，所以不会留下任何内核对象；开销远低于枚举进程。
pub fn mutex_state(name: &str) -> MutexState {
    unsafe {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wide.as_ptr())) {
            Ok(h) => {
                let r = WaitForSingleObject(h, 0);
                let _ = CloseHandle(h);
                // WAIT_OBJECT_0(0)：拿到了所有权，说明之前没人持有，关闭句柄即释放；
                // WAIT_ABANDONED(0x80)：前任持有者已死，同样视为无人持有。
                if r.0 == 0 || r.0 == 0x80 {
                    MutexState::NotHeld
                } else {
                    MutexState::Held
                }
            }
            Err(e) => {
                let code = (e.code().0 & 0xFFFF) as u32;
                if code == 2 {
                    // ERROR_FILE_NOT_FOUND：对象不存在
                    MutexState::NotHeld
                } else {
                    MutexState::Unknown(code)
                }
            }
        }
    }
}

pub struct OwnedMutex {
    pub _handle: HANDLE,
}

/// 尝试获取单实例互斥体。成功返回 Some(OwnedMutex)，已有实例持有返回 None。
pub fn acquire_mutex(name: &str) -> Option<OwnedMutex> {
    unsafe {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let h = CreateMutexW(None, false, PCWSTR(wide.as_ptr())).ok()?;
        // 与 PowerShell 的 WaitOne(0) 等价：存在但未被持有的互斥体也能拿到。
        let r = WaitForSingleObject(h, 0);
        if r.0 == 0 || r.0 == 0x80 {
            Some(OwnedMutex { _handle: h })
        } else {
            let _ = CloseHandle(h);
            None
        }
    }
}

/// 隐藏控制台并脱离 conhost（守护/看门狗模式）。
/// 1) 有控制台窗口先 SW_HIDE，避免任何可见闪烁；
/// 2) FreeConsole 让 conhost.exe（~6MB）随最后一个客户端退出而结束，常驻内存不再背着它；
/// 3) Conhost 在唯一客户端退出时曾把残留窗口以"可见"状态保留一瞬，先隐藏再脱离即可避免。
pub fn hide_own_console() {
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.0.is_null() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        let _ = FreeConsole();
    }
}

/// 手动切换事件（自动复位）：桌面按钮 / `-Toggle` 通知常驻守护执行一次“多数在运行就关闭、多数没运行就恢复”。
/// 事件对象跨会话可见（Global\），守护启动时创建并每轮 WaitForSingleObject(0) 消费，不注册即退出。
pub const TOGGLE_EVENT: &str = "Global\\NarakaBoostToggleEvent_v1";

/// 守护端创建手动切换事件对象（自动复位、初始无信号）；已在别处存在时打开并返回同一对象。
pub fn create_toggle_event() -> Option<HANDLE> {
    unsafe {
        let wide: Vec<u16> = TOGGLE_EVENT
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        match CreateEventW(None, false, false, PCWSTR(wide.as_ptr())) {
            Ok(h) => Some(h),
            // 同名事件已存在（例如上次残留）：Open 返回同一内核对象
            Err(_) => OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())).ok(),
        }
    }
}

/// 客户端（`-Toggle`）触发一次手动切换：打开已存在的事件置为有信号；没有守护时返回 None（不自行创建）。
pub fn signal_toggle_event() -> Option<()> {
    unsafe {
        let wide: Vec<u16> = TOGGLE_EVENT
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let h = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())).ok()?;
        let r = SetEvent(h);
        let _ = CloseHandle(h);
        r.ok()
    }
}

/// 主循环每轮非阻塞消费一次手动切换事件；有信号返回 true（自动复位事件读取即清除）。
pub fn take_toggle_event(ev: HANDLE) -> bool {
    unsafe { WaitForSingleObject(ev, 0) == WAIT_OBJECT_0 }
}

/// 把进程级错误模式设为不弹任何系统对话框（写失败无介质、异常时无弹窗）。
pub fn suppress_error_ui() {
    unsafe {
        let mode = THREAD_ERROR_MODE(
            SEM_FAILCRITICALERRORS.0 | SEM_NOGPFAULTERRORBOX.0 | SEM_NOOPENFILEERRORBOX.0,
        );
        let _ = SetErrorMode(mode);
    }
}

/// 是否存在另一个名为 `<base>.exe` 的进程（忽略本进程）。仅看门狗在互斥体无法判断时兜底用。
pub fn other_process_with_base_exists(base: &str) -> bool {
    let me = std::process::id();
    with_snapshot(|s| s.other_with_base(base, me))
}

pub fn set_own_below_normal() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

pub fn trim_working_set() {
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Get-IdleSeconds 等价：距最后一次键鼠输入的秒数（32 位 TickCount 回绕语义）。
pub fn idle_seconds() -> i64 {
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !GetLastInputInfo(&mut lii).as_bool() {
            return 0;
        }
        let now = windows::Win32::System::SystemInformation::GetTickCount();
        let ms = now.wrapping_sub(lii.dwTime);
        (ms / 1000) as i64
    }
}

pub fn terminate_pid(pid: u32) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid).map_err(|e| err_text(&e))?;
        let r = TerminateProcess(h, 1);
        let _ = CloseHandle(h);
        r.map_err(|e| err_text(&e))
    }
}

pub fn set_process_high(pid: u32) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(PROCESS_SET_INFORMATION, false, pid).map_err(|e| err_text(&e))?;
        let r = SetPriorityClass(h, HIGH_PRIORITY_CLASS);
        let _ = CloseHandle(h);
        r.map_err(|e| err_text(&e))
    }
}

pub fn err_text(e: &windows::core::Error) -> String {
    e.to_string()
}

/// 等进程退出最多 ms 毫秒。打不开句柄或等待失败返回 Err（调用方 sleep 5s）。
pub fn wait_pid_exit(pid: u32, ms: u32) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(
            windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(0x00100000)
                | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .map_err(|e| err_text(&e))?;
        let r = WaitForSingleObject(h, ms);
        let _ = CloseHandle(h);
        if r.0 == 0xFFFFFFFF {
            Err("WaitForSingleObject failed".to_string())
        } else {
            Ok(())
        }
    }
}

/// 用 CreateProcessW 启动进程，返回 PID。cmdline 必须含可执行文件名（首 token）。
pub fn create_process(cmdline: &str, workdir: Option<&str>, hidden: bool) -> Result<u32, String> {
    create_process_as(cmdline, workdir, hidden, None)
}

/// 当前桌面外壳（explorer.exe）的 PID，用于让恢复的应用挂到 explorer 进程树下，
/// 不再作为 naraka-daemon 的子进程被任务管理器/监控工具算作守护的占用。
pub fn shell_window_pid() -> Option<u32> {
    unsafe {
        let hwnd = GetShellWindow();
        if !hwnd.0.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != std::process::id() {
                return Some(pid);
            }
        }
    }
    pids_by_base("explorer").into_iter().next()
}

/// CreateProcessW，可选指定父进程（PROC_THREAD_ATTRIBUTE_PARENT_PROCESS）。
/// 指定父进程失败（打开父进程/属性列表出错）时自动回退为普通 CreateProcessW。
pub fn create_process_as(
    cmdline: &str,
    workdir: Option<&str>,
    hidden: bool,
    parent_pid: Option<u32>,
) -> Result<u32, String> {
    unsafe {
        let mut cmd_w: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
        let cwd_w: Option<Vec<u16>> =
            workdir.map(|d| d.encode_utf16().chain(std::iter::once(0)).collect());
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        if hidden {
            si.dwFlags = STARTF_USESHOWWINDOW;
            si.wShowWindow = SW_HIDE.0 as u16;
        }
        let cwd_param = match &cwd_w {
            Some(w) => PCWSTR(w.as_ptr()),
            None => PCWSTR::null(),
        };
        // hidden（恢复控制台程序）：SW_HIDE + CREATE_NO_WINDOW，从无控制台进程拉起时也不闪黑窗
        let flags = if hidden {
            CREATE_NO_WINDOW
        } else {
            PROCESS_CREATION_FLAGS(0)
        };
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

        // 尝试带上父进程属性（父进程=explorer）；任何一步失败都回退普通启动
        let mut parent_handle: Option<HANDLE> = None;
        let mut attr_buf: Vec<usize> = Vec::new();
        if let Some(ppid) = parent_pid {
            if let Ok(h) = OpenProcess(PROCESS_CREATE_PROCESS, false, ppid) {
                let mut size: usize = 0;
                let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
                if size > 0 {
                    let words = size.div_ceil(std::mem::size_of::<usize>());
                    attr_buf = vec![0usize; words];
                    let list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);
                    if InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).is_ok() {
                        let ok = UpdateProcThreadAttribute(
                            list,
                            0,
                            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                            Some(&h as *const HANDLE as *const c_void),
                            std::mem::size_of::<HANDLE>(),
                            None,
                            None,
                        )
                        .is_ok();
                        if ok {
                            parent_handle = Some(h);
                        } else {
                            DeleteProcThreadAttributeList(list);
                        }
                    }
                }
            }
        }

        let mut siex: STARTUPINFOEXW = std::mem::zeroed();
        siex.StartupInfo = si;
        let res = if parent_handle.is_some() {
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);
            siex.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            siex.lpAttributeList = list;
            let r = CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(cmd_w.as_mut_ptr())),
                None,
                None,
                false,
                flags | EXTENDED_STARTUPINFO_PRESENT,
                None,
                cwd_param,
                &siex.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(list);
            r
        } else {
            CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(cmd_w.as_mut_ptr())),
                None,
                None,
                false,
                flags,
                None,
                cwd_param,
                &siex.StartupInfo,
                &mut pi,
            )
        };
        if let Some(h) = parent_handle {
            let _ = CloseHandle(h);
        }
        match res {
            Ok(()) => {
                let pid = pi.dwProcessId;
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
                Ok(pid)
            }
            Err(e) => Err(err_text(&e)),
        }
    }
}

struct EnumCtx {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    let mut wpid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut wpid));
    if wpid == ctx.pid && IsWindowVisible(hwnd).as_bool() {
        let owner_null = match GetWindow(hwnd, GW_OWNER) {
            Ok(owner) => owner.0.is_null(),
            Err(_) => true,
        };
        if owner_null {
            ctx.hwnd = hwnd;
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// 等价 CloseMainWindow：找该 PID 的可见无 owner 顶层窗口，发 WM_CLOSE。
pub fn close_main_window(pid: u32) {
    unsafe {
        let mut ctx = EnumCtx {
            pid,
            hwnd: HWND(std::ptr::null_mut()),
        };
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
        if !ctx.hwnd.0.is_null() {
            let _ = PostMessageW(Some(ctx.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn sleep_secs(s: u64) {
    unsafe {
        Sleep(s.saturating_mul(1000).min(u32::MAX as u64) as u32);
    }
}

pub fn sleep_ms(ms: u64) {
    unsafe {
        Sleep(ms.min(u32::MAX as u64) as u32);
    }
}

// ---------------------------------------------------------------------------
// WMI 亮度（root\wmi / WmiMonitorBrightness.CurrentBrightness）
// ---------------------------------------------------------------------------

const BRIGHTNESS_TTL_SECS: f64 = 60.0;

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn connect_services() -> windows::core::Result<ISWbemServices> {
    unsafe {
        let locator: ISWbemLocator = CoCreateInstance(
            &SWbemLocator,
            None::<&windows::core::IUnknown>,
            CLSCTX_INPROC_SERVER,
        )?;
        locator.ConnectServer(
            &BSTR::from("."),
            &BSTR::from("root\\wmi"),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            0,
            None::<&IDispatch>,
        )
    }
}

unsafe fn variant_to_i32(v: &VARIANT) -> Option<i32> {
    let inner = &*v.Anonymous.Anonymous;
    let vt = inner.vt.0 as u32;
    let u = &inner.Anonymous;
    match vt {
        3 => Some(u.lVal),                                // VT_I4
        2 => Some(u.iVal as i32),                         // VT_I2
        19 => Some(u.ulVal as i32),                       // VT_UI4
        18 => Some(u.uiVal as i32),                       // VT_UI2
        17 => Some(u.bVal as i32),                        // VT_UI1
        16 => Some(u.cVal as i32),                        // VT_I1
        20 => Some(u.llVal as i32),                       // VT_I8
        21 => Some(u.ullVal as i32),                      // VT_UI8
        11 => Some(if u.boolVal.0 != 0 { 1 } else { 0 }), // VT_BOOL
        5 => Some(u.dblVal as i32),                       // VT_R8
        _ => None,
    }
}

fn query_brightness(svc: &ISWbemServices) -> windows::core::Result<Option<i32>> {
    unsafe {
        let set = svc.ExecQuery(
            &BSTR::from("SELECT * FROM WmiMonitorBrightness"),
            &BSTR::from("WQL"),
            0,
            None::<&IDispatch>,
        )?;
        let count = set.Count()?;
        if count <= 0 {
            return Ok(None);
        }
        let obj = set.ItemIndex(0)?;
        let props = obj.Properties_()?;
        let prop = props.Item(&BSTR::from("CurrentBrightness"), 0)?;
        let mut var: VARIANT = prop.Value()?;
        let val = variant_to_i32(&var);
        let _ = VariantClear(&mut var);
        Ok(val)
    }
}

pub struct Brightness {
    cache_value: Option<i32>,
    cache_at: Option<Instant>,
    services: Option<ISWbemServices>,
}

impl Brightness {
    pub fn new() -> Self {
        Self {
            cache_value: None,
            cache_at: None,
            services: None,
        }
    }

    /// Get-ScreenBrightness 等价：force=false 时 60 秒缓存（含 null 结果）。
    pub fn get(&mut self, force: bool) -> Option<i32> {
        if !force {
            if let Some(at) = self.cache_at {
                if at.elapsed().as_secs_f64() < BRIGHTNESS_TTL_SECS {
                    return self.cache_value;
                }
            }
        }
        let v = self.query();
        self.cache_value = v;
        self.cache_at = Some(Instant::now());
        v
    }

    fn query(&mut self) -> Option<i32> {
        for _ in 0..2 {
            if self.services.is_none() {
                match connect_services() {
                    Ok(s) => self.services = Some(s),
                    Err(_) => return None,
                }
            }
            let res = match self.services.as_ref() {
                Some(svc) => query_brightness(svc),
                None => return None,
            };
            match res {
                Ok(v) => return v,
                Err(_) => {
                    self.services = None;
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// shell:AppsFolder 枚举（Get-StartApps 等价）
// ---------------------------------------------------------------------------

unsafe fn pwstr_take<F: FnOnce() -> windows::core::Result<PWSTR>>(f: F) -> Option<String> {
    let p = f().ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const c_void));
    Some(s.unwrap_or_default())
}

/// 列出「开始菜单应用」的 (显示名, AppID/AUMID)。
pub fn list_start_apps() -> Vec<(String, String)> {
    unsafe {
        let mut out = Vec::new();
        let folder: IShellItem = match SHGetKnownFolderItem(
            &FOLDERID_AppsFolder,
            windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG(0),
            None,
        ) {
            Ok(f) => f,
            Err(_) => return out,
        };
        let enumerator: IEnumShellItems =
            match folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems) {
                Ok(e) => e,
                Err(_) => return out,
            };
        for _ in 0..2000 {
            let mut item: Option<IShellItem> = None;
            let mut fetched: u32 = 0;
            let res = enumerator.Next(std::slice::from_mut(&mut item), Some(&mut fetched));
            if res.is_err() || fetched == 0 {
                break;
            }
            let Some(item) = item else { break };
            let name = pwstr_take(|| item.GetDisplayName(SIGDN_NORMALDISPLAY)).unwrap_or_default();
            let mut app_id = String::new();
            if let Ok(item2) = item.cast::<IShellItem2>() {
                if let Some(s) = pwstr_take(|| item2.GetString(&PKEY_AppUserModel_ID)) {
                    app_id = s;
                }
            }
            if !app_id.is_empty() {
                out.push((name, app_id));
            }
        }
        out
    }
}
