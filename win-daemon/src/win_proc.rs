#![cfg(windows)]

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, ERROR_ALREADY_EXISTS, ERROR_BUFFER_OVERFLOW,
    ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    STILL_ACTIVE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GetExtendedTcpTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList,
    SetConsoleCtrlHandler, CTRL_C_EVENT,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, GetExitCodeProcess, GetProcessTimes, OpenProcess,
    QueryFullProcessImageNameW, TerminateProcess, CREATE_NEW_CONSOLE, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Quotes a single Windows command-line argument following CommandLineToArgvW rules.
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Process-lifetime Win32 named mutex enforcing a single daemon per profile.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn acquire(mutex_name: &str) -> Result<Option<Self>, String> {
        let wide = to_wide_null(OsStr::new(mutex_name));
        // SAFETY: CreateMutexW is called with a valid NUL-terminated UTF-16 string.
        let handle = unsafe { CreateMutexW(ptr::null(), 1, wide.as_ptr()) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(format!("CreateMutexW failed: {}", unsafe {
                GetLastError()
            }));
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessInspection {
    #[allow(dead_code)]
    pub pid: u32,
    pub alive: bool,
    pub exit_code: Option<u32>,
    pub creation_time_100ns: u64,
    pub exe_path: String,
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Queries live identity (alive, creation time, full executable path) of a Win32 process.
pub fn inspect_process(pid: u32) -> Option<ProcessInspection> {
    // SAFETY: OpenProcess with PROCESS_QUERY_LIMITED_INFORMATION is read-only.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }

    let mut exit_code: u32 = 0;
    let alive = unsafe { GetExitCodeProcess(handle, &mut exit_code) != 0 }
        && exit_code == STILL_ACTIVE as u32;

    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit_t = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel_t = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user_t = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let got_times = unsafe {
        GetProcessTimes(
            handle,
            &mut creation,
            &mut exit_t,
            &mut kernel_t,
            &mut user_t,
        ) != 0
    };

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let got_name =
        unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0 };

    unsafe {
        CloseHandle(handle);
    }

    if !got_times || !got_name {
        return None;
    }

    let exe_path = String::from_utf16_lossy(&buf[..len as usize]);
    Some(ProcessInspection {
        pid,
        alive,
        exit_code: if alive { None } else { Some(exit_code) },
        creation_time_100ns: filetime_to_u64(creation),
        exe_path,
    })
}

pub struct SpawnedNode {
    pub pid: u32,
    pub creation_time_100ns: u64,
    pub exe_path: String,
    _log_file: File,
}

/// Spawns `node.exe` in an isolated hidden console (`CREATE_NEW_CONSOLE` + `SW_HIDE`)
/// so graceful `CTRL_C_EVENT` shutdown can target strictly this single child process.
/// Passes executable path and argument vector directly via `CreateProcessW` (no shell).
pub fn spawn_hidden_console_node(
    node_exe: &Path,
    working_dir: &Path,
    args: &[String],
    log_path: &Path,
) -> Result<SpawnedNode, String> {
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("无法打开日志文件 {}: {e}", log_path.display()))?;

    let raw_log_handle = log_file.as_raw_handle() as HANDLE;
    // Allow child to inherit ONLY the log file handle for stdout/stderr redirection.
    if unsafe { SetHandleInformation(raw_log_handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
        == 0
    {
        return Err(format!("SetHandleInformation failed: {}", unsafe {
            GetLastError()
        }));
    }

    let app_wide = to_wide_null(node_exe.as_os_str());
    let cwd_wide = to_wide_null(working_dir.as_os_str());

    let mut cmdline_parts = Vec::with_capacity(args.len() + 1);
    cmdline_parts.push(quote_win_arg(&node_exe.to_string_lossy()));
    for a in args {
        cmdline_parts.push(quote_win_arg(a));
    }
    let mut cmdline_wide = to_wide_null(OsStr::new(&cmdline_parts.join(" ")));

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
    si.wShowWindow = SW_HIDE as u16;
    si.hStdOutput = raw_log_handle;
    si.hStdError = raw_log_handle;
    si.hStdInput = INVALID_HANDLE_VALUE;

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmdline_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1, // inherit stdout/stderr log handle
            CREATE_NEW_CONSOLE,
            ptr::null(),
            cwd_wide.as_ptr(),
            &si,
            &mut pi,
        )
    };

    if ok == 0 {
        return Err(format!(
            "CreateProcessW 启动 {} 失败 (WinError={})",
            node_exe.display(),
            unsafe { GetLastError() }
        ));
    }

    let pid = pi.dwProcessId;
    unsafe {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }

    let inspected = inspect_process(pid)
        .ok_or_else(|| format!("进程 {pid} 启动后无法核验身份（可能已立即退出）"))?;

    Ok(SpawnedNode {
        pid,
        creation_time_100ns: inspected.creation_time_100ns,
        exe_path: inspected.exe_path,
        _log_file: log_file,
    })
}

/// Checks if `127.0.0.1:<port>` is free to bind (non-destructive precheck).
pub fn is_loopback_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Returns the owning PID listening on IPv4 `127.0.0.1:<port>` or `0.0.0.0:<port>`
/// using native Win32 `GetExtendedTcpTable` (no external `netstat.exe`).
pub fn tcp_listener_owner_pid(port: u16) -> Option<u32> {
    let mut size: u32 = 0;
    let rc = unsafe {
        GetExtendedTcpTable(
            ptr::null_mut(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if rc != ERROR_INSUFFICIENT_BUFFER && rc != 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize + 4096];
    let mut buf_size = buf.len() as u32;
    let rc2 = unsafe {
        GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut _,
            &mut buf_size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if rc2 != 0 {
        return None;
    }

    let table = unsafe { &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID) };
    let num = table.dwNumEntries as usize;
    let rows_ptr = table.table.as_ptr();
    // IPv4 127.0.0.1 in network byte order (little-endian u32 = 0x0100007F)
    let loopback_nbo = u32::from_ne_bytes([127, 0, 0, 1]);
    let any_nbo = 0u32;

    for i in 0..num {
        let row: &MIB_TCPROW_OWNER_PID = unsafe { &*rows_ptr.add(i) };
        let local_port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
        if local_port == port && (row.dwLocalAddr == loopback_nbo || row.dwLocalAddr == any_nbo) {
            return Some(row.dwOwningPid);
        }
    }
    None
}

/// Helper mode executed in a dedicated no-window child process (`tavern-daemon --send-ctrl-c <pid>`).
/// Attaches ONLY to the target child's hidden console, verifies exactly 2 console members
/// (target + self), and dispatches `CTRL_C_EVENT` for graceful Node/ST shutdown.
pub fn send_ctrl_c_helper(target_pid: u32) -> Result<(), String> {
    unsafe {
        FreeConsole();
        if AttachConsole(target_pid) == 0 {
            return Err(format!(
                "AttachConsole({target_pid}) failed: {}",
                GetLastError()
            ));
        }
        let mut members = [0u32; 8];
        let count = GetConsoleProcessList(members.as_mut_ptr(), members.len() as u32);
        if count != 2 || !members[..count as usize].contains(&target_pid) {
            return Err(format!(
                "Unexpected console member set (count={count}) for target_pid={target_pid}"
            ));
        }
        if SetConsoleCtrlHandler(None, 1) == 0 {
            return Err(format!("SetConsoleCtrlHandler failed: {}", GetLastError()));
        }
        if GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) == 0 {
            return Err(format!(
                "GenerateConsoleCtrlEvent failed: {}",
                GetLastError()
            ));
        }
    }
    thread::sleep(Duration::from_millis(200));
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForceKillResult {
    Killed,
    AlreadyExited,
    OwnershipMismatch(String),
}

/// Manual user-confirmed force-kill with strict ownership re-verification.
/// Never kills an already-exited or PID-reused unrelated process.
pub fn verified_force_kill(
    pid: u32,
    expected_creation_time: u64,
    expected_exe_path: &str,
) -> Result<ForceKillResult, String> {
    let Some(info) = inspect_process(pid) else {
        return Ok(ForceKillResult::AlreadyExited);
    };
    if !info.alive {
        return Ok(ForceKillResult::AlreadyExited);
    }
    if info.creation_time_100ns != expected_creation_time {
        return Ok(ForceKillResult::OwnershipMismatch(format!(
            "PID {pid} 创建时间不匹配（检测到 PID 复用），拒绝强制结束"
        )));
    }
    if info.exe_path.to_lowercase() != expected_exe_path.to_lowercase() {
        return Ok(ForceKillResult::OwnershipMismatch(format!(
            "PID {pid} 可执行路径不匹配（实际 {}），拒绝强制结束",
            info.exe_path
        )));
    }

    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Ok(ForceKillResult::AlreadyExited);
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return Err(format!("TerminateProcess({pid}) failed: {}", unsafe {
            GetLastError()
        }));
    }
    Ok(ForceKillResult::Killed)
}

/// Probes `GET <path>` on `127.0.0.1:<port>` with `Host: <host>:<port>` and returns `(status_code, body)`.
pub fn probe_http_get(
    port: u16,
    host: &str,
    path: &str,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let mut stream =
        TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().unwrap(), timeout)
            .map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: */*\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() > deadline || raw.len() > 512 * 1024 {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }

    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "Incomplete HTTP response".to_string())?;
    let status_line = head.lines().next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("Bad HTTP status line: {status_line}"))?;
    Ok((status, body.to_string()))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Ipv4Candidate {
    pub ip: String,
    pub addr: String,
    pub adapter_name: String,
    pub is_hotspot: bool,
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 512 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

/// Enumerates active non-loopback Windows IPv4 addresses suitable for hotspot / LAN pairing.
/// Preserves Windows Mobile Hotspot (`192.168.137.x`), Wi-Fi, Ethernet, and USB tethering,
/// while sorting hotspot & physical LAN adapters ahead of virtual/VPN adapters.
pub fn list_lan_ipv4_candidates(port: u16) -> Vec<Ipv4Candidate> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf = vec![0u8; size as usize];
    let mut ret = unsafe {
        GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        )
    };
    if ret == ERROR_BUFFER_OVERFLOW {
        buf.resize(size as usize, 0);
        ret = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
    }
    if ret != 0 {
        return Vec::new();
    }

    let mut ranked: Vec<(u8, Ipv4Candidate)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cur.is_null() {
        unsafe {
            let ad = &*cur;
            // IfOperStatusUp == 1
            if ad.OperStatus == 1 {
                let friendly = wide_ptr_to_string(ad.FriendlyName);
                let desc = wide_ptr_to_string(ad.Description);
                let lower_desc = format!("{friendly} {desc}").to_ascii_lowercase();
                let mut uni = ad.FirstUnicastAddress;
                while !uni.is_null() {
                    let addr_ref = &*uni;
                    let sa = addr_ref.Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                        let sin = &*(sa as *const SOCKADDR_IN);
                        let raw_ip = sin.sin_addr.S_un.S_addr.to_ne_bytes();
                        let [a, b, c, d] = raw_ip;
                        // Skip loopback (127/8), unspecified (0/8), and APIPA link-local (169.254/16)
                        if a != 127 && a != 0 && !(a == 169 && b == 254) {
                            let ip = format!("{a}.{b}.{c}.{d}");
                            if seen.insert(ip.clone()) {
                                let is_hotspot = (a == 192 && b == 168 && c == 137)
                                    || lower_desc.contains("wi-fi direct")
                                    || lower_desc.contains("hotspot")
                                    || lower_desc.contains("mobile");
                                let is_virtual = !is_hotspot
                                    && (lower_desc.contains("vethernet")
                                        || lower_desc.contains("hyper-v")
                                        || lower_desc.contains("wsl")
                                        || lower_desc.contains("docker")
                                        || lower_desc.contains("vmware")
                                        || lower_desc.contains("virtualbox")
                                        || lower_desc.contains("loopback")
                                        || lower_desc.contains("tailscale")
                                        || lower_desc.contains("wintun")
                                        || lower_desc.contains("singbox")
                                        || lower_desc.contains("sing-box")
                                        || lower_desc.contains("mihomo")
                                        || lower_desc.contains("wireguard")
                                        || lower_desc.contains("zerotier")
                                        || lower_desc.contains("clash")
                                        || lower_desc.contains("meta")
                                        || lower_desc.contains("vpn")
                                        || lower_desc.contains("_tun")
                                        || lower_desc.contains("tap-windows"));
                                let is_rfc1918 = a == 10
                                    || (a == 172 && (16..=31).contains(&b))
                                    || (a == 192 && b == 168);
                                let prio = if is_hotspot {
                                    0
                                } else if is_rfc1918 && !is_virtual {
                                    1
                                } else if is_rfc1918 {
                                    2
                                } else {
                                    3
                                };
                                ranked.push((
                                    prio,
                                    Ipv4Candidate {
                                        addr: format!("{ip}:{port}"),
                                        ip,
                                        adapter_name: if friendly.is_empty() {
                                            desc.clone()
                                        } else {
                                            friendly.clone()
                                        },
                                        is_hotspot,
                                    },
                                ));
                            }
                        }
                    }
                    uni = addr_ref.Next;
                }
            }
            cur = ad.Next;
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.ip.cmp(&b.1.ip)));
    ranked.into_iter().map(|(_, item)| item).collect()
}
