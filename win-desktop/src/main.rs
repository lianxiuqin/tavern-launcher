#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("tavern-launcher desktop shell is Windows-only");
    std::process::exit(1);
}

#[cfg(windows)]
mod desktop {
    use std::collections::HashMap;
    use std::env;
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread;
    use std::time::Duration;

    use serde::Deserialize;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, MessageBoxW, PostQuitMessage,
        RegisterClassW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, IDI_APPLICATION,
        IDYES, MB_ICONWARNING, MB_YESNO, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
        WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
    };

    const UI_INDEX_HTML: &str = include_str!("../../ui/index.html");
    const UI_APP_CSS: &str = include_str!("../../ui/app.css");
    const UI_APP_JS: &str = include_str!("../../ui/app.js");
    const UI_I18N_ZH: &str = include_str!("../../ui/i18n/zh-CN.json");

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const CMD_OPEN_UI: usize = 1001;
    const CMD_SHUTDOWN_ALL: usize = 1002;

    static UI_STATE: OnceLock<Arc<UiBridge>> = OnceLock::new();

    #[derive(Debug, Clone, Deserialize)]
    struct DaemonEndpoint {
        addr: String,
        token: String,
    }

    struct UiBridge {
        profile_dir: PathBuf,
        ui_url: String,
        stop_flag: AtomicBool,
    }

    impl UiBridge {
        fn read_endpoint(&self) -> Option<DaemonEndpoint> {
            let p = self.profile_dir.join("daemon-endpoint.json");
            let raw = fs::read_to_string(p).ok()?;
            serde_json::from_str(&raw).ok()
        }

        fn forward_to_daemon(&self, method: &str, path: &str, body: &str) -> (u16, String) {
            let Some(ep) = self.read_endpoint() else {
                return (
                    503,
                    r#"{"ok":false,"error":{"code":"IO_ERROR","message":"后台管理进程未运行，请在电脑端手动恢复后台"}}"#.to_string(),
                );
            };
            let Ok(mut stream) = TcpStream::connect(&ep.addr) else {
                return (
                    503,
                    r#"{"ok":false,"error":{"code":"IO_ERROR","message":"无法连接到后台管理进程（可能已退出，请手动恢复）"}}"#.to_string(),
                );
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(180)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

            let bytes = body.as_bytes();
            let req = if method == "POST" {
                format!(
                    "POST {path} HTTP/1.1\r\nHost: {}\r\nX-Tavern-Control-Token: {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    ep.addr, ep.token, bytes.len(), body
                )
            } else {
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {}\r\nX-Tavern-Control-Token: {}\r\nConnection: close\r\n\r\n",
                    ep.addr, ep.token
                )
            };
            if stream.write_all(req.as_bytes()).is_err() {
                return (
                    502,
                    r#"{"ok":false,"error":{"code":"IO_ERROR","message":"向后台发送请求失败"}}"#
                        .to_string(),
                );
            }
            let mut resp_bytes = Vec::new();
            let _ = stream.read_to_end(&mut resp_bytes);
            let text = String::from_utf8_lossy(&resp_bytes);
            if let Some((head, resp_body)) = text.split_once("\r\n\r\n") {
                let code = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|s| s.parse::<u16>().ok())
                    .unwrap_or(500);
                (code, resp_body.to_string())
            } else {
                (
                    502,
                    r#"{"ok":false,"error":{"code":"IO_ERROR","message":"后台响应异常"}}"#
                        .to_string(),
                )
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_in_default_browser(url: &str) {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return;
        }
        let op = to_wide_null("open");
        let target = to_wide_null(url);
        unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                1,
            );
        }
    }

    fn write_http(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            503 => "Service Unavailable",
            _ => "Error",
        };
        let bytes = body.as_bytes();
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(bytes);
    }

    fn handle_ui_connection(bridge: &UiBridge, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let Ok(cloned) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(cloned);
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
            return;
        }
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            return;
        }
        let method = parts[0];
        let path = parts[1].split('?').next().unwrap_or(parts[1]);

        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let t = line.trim_end_matches(['\r', '\n']);
            if t.is_empty() {
                break;
            }
            if let Some((k, v)) = t.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut body_bytes = vec![0u8; len.min(1024 * 1024)];
        if !body_bytes.is_empty() && reader.read_exact(&mut body_bytes).is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&body_bytes).into_owned();

        // Reject cross-origin requests from ST pages (http://st-*.localhost:<port>) or external sites
        if let Some(origin) = headers.get("origin") {
            let expected = bridge.ui_url.trim_end_matches('/');
            if !origin.eq_ignore_ascii_case(expected) {
                write_http(
                    &mut stream,
                    403,
                    "application/json; charset=utf-8",
                    r#"{"ok":false,"error":{"code":"PERMISSION_DENIED","message":"cross-origin control request blocked"}}"#,
                );
                return;
            }
        }

        match (method, path) {
            ("GET", "/" | "/index.html") => {
                write_http(&mut stream, 200, "text/html; charset=utf-8", UI_INDEX_HTML);
            }
            ("GET", "/app.css") => {
                write_http(&mut stream, 200, "text/css; charset=utf-8", UI_APP_CSS);
            }
            ("GET", "/app.js") => {
                write_http(
                    &mut stream,
                    200,
                    "application/javascript; charset=utf-8",
                    UI_APP_JS,
                );
            }
            ("GET", "/i18n/zh-CN.json") => {
                write_http(
                    &mut stream,
                    200,
                    "application/json; charset=utf-8",
                    UI_I18N_ZH,
                );
            }
            ("POST", "/ui/open-browser") => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(origin) = v.get("origin").and_then(|o| o.as_str()) {
                        open_in_default_browser(origin);
                    }
                }
                write_http(
                    &mut stream,
                    200,
                    "application/json; charset=utf-8",
                    r#"{"ok":true}"#,
                );
            }
            _ if path.starts_with("/api/v1/") => {
                let (code, resp_json) = bridge.forward_to_daemon(method, path, &body);
                write_http(
                    &mut stream,
                    code,
                    "application/json; charset=utf-8",
                    &resp_json,
                );
            }
            _ => {
                write_http(&mut stream, 404, "text/plain; charset=utf-8", "Not Found");
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_CALLBACK => {
                let event = lparam as u32;
                if event == WM_LBUTTONUP {
                    if let Some(st) = UI_STATE.get() {
                        open_in_default_browser(&st.ui_url);
                    }
                } else if event == WM_RBUTTONUP {
                    let hmenu = CreatePopupMenu();
                    let open_txt = to_wide_null("打开 Tavern Launcher");
                    let exit_txt = to_wide_null("停止全部环境并退出");
                    AppendMenuW(hmenu, MF_STRING, CMD_OPEN_UI, open_txt.as_ptr());
                    AppendMenuW(hmenu, MF_STRING, CMD_SHUTDOWN_ALL, exit_txt.as_ptr());
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    TrackPopupMenu(
                        hmenu,
                        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        ptr::null(),
                    );
                    DestroyMenu(hmenu);
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                if id == CMD_OPEN_UI {
                    if let Some(st) = UI_STATE.get() {
                        open_in_default_browser(&st.ui_url);
                    }
                } else if id == CMD_SHUTDOWN_ALL {
                    let title = to_wide_null("确认退出 Tavern Launcher");
                    let text = to_wide_null(
                        "是否停止全部正在运行的受管酒馆环境并退出管理后台？\n已有远程连接将会断开，未完成的生成可能中断。",
                    );
                    if MessageBoxW(
                        hwnd,
                        text.as_ptr(),
                        title.as_ptr(),
                        MB_YESNO | MB_ICONWARNING,
                    ) == IDYES
                    {
                        if let Some(st) = UI_STATE.get() {
                            let _ = st.forward_to_daemon("POST", "/api/v1/shutdown", "{}");
                            st.stop_flag.store(true, Ordering::SeqCst);
                        }
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run() {
        let args: Vec<String> = env::args().collect();
        let mut profile_dir = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("TavernLauncher")
            .join("desktop-profile");
        let mut headless_ui_port: Option<u16> = None;
        let mut open_on_start = true;

        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--profile-dir" if i + 1 < args.len() => {
                    profile_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--headless-ui-port" if i + 1 < args.len() => {
                    headless_ui_port = args[i + 1].parse().ok();
                    open_on_start = false;
                    i += 2;
                }
                "--no-open" => {
                    open_on_start = false;
                    i += 1;
                }
                _ => i += 1,
            }
        }

        let bind_port = headless_ui_port.unwrap_or(0);
        let listener = match TcpListener::bind(("127.0.0.1", bind_port)) {
            Ok(l) => l,
            Err(_) => return,
        };
        let local_addr = listener.local_addr().unwrap();
        let ui_url = format!("http://{local_addr}/");

        let bridge = Arc::new(UiBridge {
            profile_dir,
            ui_url: ui_url.clone(),
            stop_flag: AtomicBool::new(false),
        });
        let _ = UI_STATE.set(Arc::clone(&bridge));

        let http_bridge = Arc::clone(&bridge);
        thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !http_bridge.stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let b = Arc::clone(&http_bridge);
                        thread::spawn(move || handle_ui_connection(&b, stream));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        // Headless test mode: serve UI until terminated
        if headless_ui_port.is_some() {
            while !bridge.stop_flag.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(100));
            }
            return;
        }

        if open_on_start {
            open_in_default_browser(&ui_url);
        }

        // Native Win32 System Tray message loop (closing browser window keeps tray & daemon alive!)
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let class_name = to_wide_null("TavernLauncherTrayWindow");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: LoadIconW(ptr::null_mut(), IDI_APPLICATION),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            nid.hIcon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
            let tip = to_wide_null("Tavern Launcher（后台运行中）");
            let copy_len = tip.len().min(nid.szTip.len());
            nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
            Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

#[cfg(windows)]
fn main() {
    desktop::run();
}
