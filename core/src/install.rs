//! User-initiated installation of a pinned stock ST distribution. A mirror only
//! supplies bytes: neither the trust root nor the manifest comes from the network.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bundle::{hash_file_sha256, install_verified_bundle};
use crate::error::{CoreError, ErrorCode};
use crate::manifest::{TargetPlatform, TargetSpec};
use crate::signing::{verify_signed_envelope, SignedBundleEnvelope, TrustedKeyRing};

mod source;
const PUBLIC_KEY: &str = "PhcoqiFpo3f+DXRX7g9fZEK0bz1/3Dk/mmKgw5v8A2s=";
const SOURCES: &str = include_str!("../catalog/sources.json");

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct InstallOptions {
    pub urls: Vec<String>,
    pub source: bool,
    pub mirror: bool,
    pub file: Option<PathBuf>,
}

#[derive(Default, Serialize, Clone)]
struct Progress {
    env_id: String,
    phase: &'static str,
    busy: bool,
    received: u64,
    total: u64,
    provider: &'static str,
    rate: u64,
    attempt: usize,
    error: Option<String>,
    notice: Option<String>,
    cached: bool,
}
static JOB: Mutex<Option<Progress>> = Mutex::new(None);

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidStateTransition, message)
}

fn pinned(target: &TargetSpec) -> Result<(SignedBundleEnvelope, TrustedKeyRing), CoreError> {
    let raw = match target.platform {
        TargetPlatform::Windows => {
            include_str!("../catalog/st-1.19.1-windows-x64-b1.manifest.json")
        }
        TargetPlatform::Android => {
            include_str!("../catalog/st-1.19.1-android-arm64-b1.manifest.json")
        }
    };
    let envelope: SignedBundleEnvelope =
        serde_json::from_str(raw).map_err(|_| invalid("内置整包清单损坏"))?;
    let mut keys = TrustedKeyRing::new();
    keys.insert_base64("dev-rc-key-1", PUBLIC_KEY);
    verify_signed_envelope(&envelope, target, &keys)?;
    Ok((envelope, keys))
}

pub fn status(cache: &Path, target: &TargetSpec) -> Result<Value, CoreError> {
    let (env, _) = pinned(target)?;
    let hash = &env.manifest.sha256;
    let total = env.manifest.package_bytes;
    let sources: Value = serde_json::from_str(SOURCES).map_err(|_| invalid("下载源配置错误"))?;
    let job = JOB.lock().unwrap().clone();
    Ok(json!({
        "job":job,"total":total,"sha256":hash,
        "cache":cache.join(format!("{hash}.zip")).metadata().is_ok_and(|m|m.len()==total),
        "partial":cache.join(format!("{hash}.part")).metadata().map(|m|m.len()).unwrap_or(0),
        "urls":sources[target.platform.as_str()], "source_cache":source::cached(cache)
    }))
}

pub fn busy(id: &str) -> bool {
    JOB.lock()
        .unwrap()
        .as_ref()
        .is_some_and(|j| j.busy && j.env_id == id)
}

fn progress(f: impl FnOnce(&mut Progress)) {
    if let Some(job) = JOB.lock().unwrap().as_mut() {
        f(job);
    }
}

fn phase(value: &'static str) {
    progress(|j| {
        j.phase = value;
        j.rate = 0;
    });
}

pub struct Install {
    pub env_id: String,
    pub root: PathBuf,
    pub cache: PathBuf,
    pub target: TargetSpec,
    pub urls: Vec<String>,
    pub source: bool,
    pub mirror: bool,
    pub offline: Option<File>,
}

impl Install {
    /// Called only after the platform has checked the target is stopped.
    pub fn start(self, finished: impl FnOnce() + Send + 'static) -> Result<Value, CoreError> {
        if self.root.join("stock").exists() || self.root.join("server.js").exists() {
            return Err(invalid("此环境已有程序，请新建空白环境安装。"));
        }
        if self.urls.len() > 2 {
            return Err(invalid("最多填写主、备用两个下载地址。"));
        }
        for url in &self.urls {
            validate_url(url)?;
        }
        let mut slot = JOB.lock().unwrap();
        if slot.as_ref().is_some_and(|j| j.busy) {
            return Err(invalid("已有安装任务，请等待完成。"));
        }
        *slot = Some(Progress {
            env_id: self.env_id.clone(),
            phase: "checking",
            busy: true,
            ..Default::default()
        });
        let worker = std::thread::Builder::new()
            .name("st-install".to_string())
            .spawn(move || {
                let result = self.run();
                finished();
                progress(|j| {
                    j.busy = false;
                    j.phase = if result.is_ok() { "done" } else { "failed" };
                    j.error = result.err().map(|e| e.message);
                    j.rate = 0;
                });
            });
        if worker.is_err() {
            *slot = None;
            return Err(invalid("无法启动安装任务。"));
        }
        Ok(json!({"started":true}))
    }

    fn run(self) -> Result<(), CoreError> {
        let (envelope, keys) = pinned(&self.target)?;
        let m = &envelope.manifest;
        fs::create_dir_all(&self.cache).map_err(storage)?;
        fs::create_dir_all(&self.root).map_err(storage)?;
        let archive = self.cache.join(format!("{}.zip", m.sha256));
        let part = self.cache.join(format!("{}.part", m.sha256));
        let valid = |path: &Path| -> Result<bool, CoreError> {
            if !path.is_file() {
                return Ok(false);
            }
            let (len, hash) = hash_file_sha256(path)?;
            Ok(len == m.package_bytes && hash == m.sha256)
        };
        let token = format!("{:016x}", OsRng.next_u64());
        let staged = self.root.join(format!(".verified-{token}"));
        let dest = self.root.join("stock");
        let free = fs2::available_space(&self.root).map_err(storage)?;
        if free < m.extracted_size + 16 * 1024 * 1024 {
            return Err(invalid("安装目录空间不足。"));
        }
        if self.source && self.offline.is_none() && !valid(&archive)? {
            fs::create_dir(&staged).map_err(storage)?;
            progress(|j| j.cached = source::cached(&self.cache));
            if let Err(e) = source::assemble(&self.cache, &staged, m, self.mirror) {
                let _ = fs::remove_dir_all(&staged);
                return Err(e);
            }
        } else {
            progress(|j| j.total = m.package_bytes);
            if let Some(mut file) = self.offline {
                phase("importing");
                let temp = self.cache.join("incoming.zip");
                let result = (|| {
                    let mut out = File::create(&temp).map_err(storage)?;
                    copy_stream(&mut file, &mut out, 0, m.package_bytes).map_err(|_| {
                        invalid("无法读取整包或长度不符，请选择配套 ST 1.19.1 b1 ZIP。")
                    })?;
                    drop(out);
                    phase("verifying");
                    if !valid(&temp)? {
                        return Err(invalid("离线整包校验失败，请选择配套 ST 1.19.1 b1 ZIP。"));
                    }
                    fs::rename(&temp, &archive).map_err(storage)
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&temp);
                }
                result?;
            } else if valid(&archive)? {
                progress(|j| j.cached = true);
            } else {
                if archive.is_file() {
                    fs::remove_file(&archive).map_err(storage)?;
                }
                if self.urls.is_empty() {
                    return Err(invalid(
                        "没有可用缓存。请填写整包下载直链，或选择离线导入。",
                    ));
                }
                let mut last_error = String::new();
                for attempt in 0..3 {
                    if attempt > 0 {
                        phase("retrying");
                        std::thread::sleep(Duration::from_secs(attempt as u64));
                    }
                    progress(|j| j.attempt = attempt + 1);
                    let url = &self.urls[attempt % self.urls.len()];
                    if let Err(message) = download(url, &part, m.package_bytes) {
                        last_error = message;
                        continue;
                    }
                    phase("verifying");
                    if valid(&part)? {
                        fs::rename(&part, &archive).map_err(storage)?;
                        break;
                    }
                    fs::remove_file(&part).map_err(storage)?;
                    last_error = "整包 SHA-256 不匹配，已丢弃错误文件。".to_string();
                }
                if !archive.is_file() {
                    return Err(invalid(format!(
                        "下载失败：{last_error} 请检查直链后重试。"
                    )));
                }
            }

            phase("extracting");
            install_verified_bundle(
                &envelope,
                &archive,
                &staged,
                &self.target,
                &keys,
                free,
                &token,
            )?;
        }
        let result = if dest.exists() || self.root.join("server.js").exists() {
            Err(invalid("目标已存在，未覆盖原有程序。"))
        } else {
            fs::rename(staged.join("stock"), dest).map_err(storage)
        };
        let _ = fs::remove_dir_all(&staged);
        result
    }
}

fn storage(err: io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        format!("读写安装目录失败，请检查权限与剩余空间：{err}"),
    )
}

// HTTP is restricted to literal loopback for local distribution and integration
// tests. Do not follow redirects from plain HTTP. Never log query strings.
fn validate_url(url: &str) -> Result<bool, CoreError> {
    let bad = || invalid("请输入 HTTPS 整包直链，不支持分享页或带用户名密码的地址。");
    if url.len() > 4096 || url.contains(['#', '\\']) {
        return Err(bad());
    }
    let uri = url.parse::<ureq::http::Uri>().map_err(|_| bad())?;
    if uri.authority().is_none_or(|a| a.as_str().contains('@')) {
        return Err(bad());
    }
    match uri.scheme_str() {
        Some("https") => Ok(true),
        Some("http") if uri.host() == Some("127.0.0.1") => Ok(false),
        _ => Err(bad()),
    }
}

fn init_tls() {
    // Cross-compile with the same portable provider on Windows and Android.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[derive(Clone, Copy)]
pub(super) struct DownloadPolicy {
    pub connect_timeout: Duration,
    pub response_timeout: Duration,
    pub read_timeout: Duration,
    pub min_rate_bps: Option<u64>,
    pub warmup: Duration,
    pub window: Duration,
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(12),
            response_timeout: Duration::from_secs(25),
            read_timeout: Duration::from_secs(30),
            min_rate_bps: None,
            warmup: Duration::from_secs(5),
            window: Duration::from_secs(5),
        }
    }
}

pub(super) enum DownloadError {
    Slow { avg_bps: u64, message: String },
    Failed(String),
}

impl DownloadError {
    pub(super) fn message(self) -> String {
        match self {
            Self::Slow { message, .. } | Self::Failed(message) => message,
        }
    }
}

fn download(url: &str, path: &Path, total: u64) -> Result<(), String> {
    download_with_policy(url, path, total, DownloadPolicy::default()).map_err(|e| e.message())
}

pub(super) fn download_with_policy(
    url: &str,
    path: &Path,
    total: u64,
    policy: DownloadPolicy,
) -> Result<(), DownloadError> {
    let secure = validate_url(url).map_err(|e| DownloadError::Failed(e.message))?;
    init_tls();
    let mut builder = ureq::Agent::config_builder()
        .https_only(secure)
        .max_redirects(if secure { 6 } else { 0 })
        .http_status_as_error(false)
        .timeout_connect(Some(policy.connect_timeout))
        .timeout_resolve(Some(policy.connect_timeout))
        .timeout_recv_response(Some(policy.response_timeout))
        .timeout_per_read(Some(policy.read_timeout));
    if !secure {
        builder = builder.proxy(None);
    }
    let agent: ureq::Agent = builder.build().into();
    let mut offset = path.metadata().map(|m| m.len()).unwrap_or_default();
    if offset == total {
        return Ok(());
    }
    if offset > total {
        offset = 0;
    }

    for range_try in 0..2 {
        progress(|j| {
            j.phase = "connecting";
            j.received = offset;
            j.rate = 0;
        });
        let mut req = agent.get(url).header("Accept-Encoding", "identity");
        if offset > 0 {
            req = req.header("Range", format!("bytes={offset}-"));
        }
        let mut res = req
            .call()
            .map_err(|_| DownloadError::Failed("连接超时或 HTTPS 连接失败。".to_string()))?;
        match res.status().as_u16() {
            200 => offset = 0,
            206 => {
                let expected = format!("bytes {}-{}/{}", offset, total - 1, total);
                if res
                    .headers()
                    .get("Content-Range")
                    .and_then(|v| v.to_str().ok())
                    != Some(expected.as_str())
                {
                    if range_try == 0 && offset > 0 {
                        let _ = fs::remove_file(path);
                        offset = 0;
                        continue;
                    }
                    return Err(DownloadError::Failed("服务器返回的续传范围不符。".into()));
                }
            }
            416 if range_try == 0 && offset > 0 => {
                let _ = fs::remove_file(path);
                offset = 0;
                continue;
            }
            416 => {
                let _ = fs::remove_file(path);
                return Err(DownloadError::Failed("服务器拒绝续传，将从头重试。".into()));
            }
            code => {
                return Err(DownloadError::Failed(format!("服务器返回 HTTP {code}。")));
            }
        }
        if let Some(size) = res.headers().get("Content-Length") {
            let len = size.to_str().ok().and_then(|s| s.parse::<u64>().ok());
            if len != Some(total - offset) {
                return Err(DownloadError::Failed(
                    "文件大小不符，请确认链接指向正确安装包。".into(),
                ));
            }
        }
        let mut out = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .append(offset > 0)
            .open(path)
            .map_err(|e| DownloadError::Failed(storage(e).message))?;
        phase("downloading");
        return copy_stream_with_policy(
            &mut res.body_mut().as_reader(),
            &mut out,
            offset,
            total,
            policy,
        );
    }
    Err(DownloadError::Failed("续传协商失败。".into()))
}

fn copy_stream(input: &mut impl Read, out: &mut File, received: u64, total: u64) -> io::Result<()> {
    copy_stream_with_policy(input, out, received, total, DownloadPolicy::default()).map_err(|e| {
        match e {
            DownloadError::Slow { .. } => io::Error::new(io::ErrorKind::TimedOut, "low speed"),
            DownloadError::Failed(msg) => io::Error::other(msg),
        }
    })
}

fn copy_stream_with_policy(
    input: &mut impl Read,
    out: &mut File,
    mut received: u64,
    total: u64,
    policy: DownloadPolicy,
) -> Result<(), DownloadError> {
    let mut buffer = vec![0; 128 * 1024];
    let begin = Instant::now();
    let start = received;
    let mut window_start: Option<Instant> = None;
    let mut window_bytes: u64 = 0;
    loop {
        let n = input
            .read(&mut buffer)
            .map_err(|e| DownloadError::Failed(format!("传输中断或写入失败（{}）。", e.kind())))?;
        if n == 0 {
            break;
        }
        if received + n as u64 > total {
            return Err(DownloadError::Failed(
                "传输中断或写入失败（invalid data）。".into(),
            ));
        }
        out.write_all(&buffer[..n])
            .map_err(|e| DownloadError::Failed(format!("传输中断或写入失败（{}）。", e.kind())))?;
        received += n as u64;
        let now = Instant::now();
        let elapsed = now.duration_since(begin);
        let overall_bps = ((received - start) as f64 / elapsed.as_secs_f64().max(0.1)) as u64;
        progress(|j| {
            j.received = received;
            j.rate = overall_bps;
        });

        if let Some(min_bps) = policy.min_rate_bps {
            if elapsed >= policy.warmup {
                match window_start {
                    None => {
                        window_start = Some(now);
                        window_bytes = n as u64;
                    }
                    Some(ws) => {
                        window_bytes += n as u64;
                        let win_elapsed = now.duration_since(ws);
                        if win_elapsed >= policy.window {
                            let win_bps =
                                (window_bytes as f64 / win_elapsed.as_secs_f64().max(0.1)) as u64;
                            if win_bps < min_bps && received < total {
                                let _ = out.sync_data();
                                return Err(DownloadError::Slow {
                                    avg_bps: win_bps.max(1),
                                    message: format!(
                                        "当前节点速率过低（{} KB/s），准备切换加速节点。",
                                        win_bps / 1024
                                    ),
                                });
                            }
                            window_start = Some(now);
                            window_bytes = 0;
                        }
                    }
                }
            }
        }
    }
    if received != total {
        return Err(DownloadError::Failed(
            "传输中断或写入失败（unexpected end of file）。".into(),
        ));
    }
    out.sync_all()
        .map_err(|e| DownloadError::Failed(format!("刷盘失败（{}）。", e.kind())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_signed_catalogs_match_the_stock_archive() {
        let a = pinned(&TargetSpec::android_arm64()).unwrap().0;
        let w = pinned(&TargetSpec::windows_x64()).unwrap().0;
        assert_eq!(a.manifest.sha256, w.manifest.sha256);
        assert_eq!(w.manifest.package_bytes, 135767531);
    }
    #[test]
    fn transport_policy() {
        for bad in [
            "http://example.org/st.zip",
            "http://127.0.0.1.example.org/",
            "file:///tmp/x",
            "https://user:pass@example.org/x",
        ] {
            assert!(validate_url(bad).is_err());
        }
        assert!(validate_url("https://github.com/org/repo/releases/download/b1/st.zip").unwrap());
        assert!(!validate_url("http://127.0.0.1:8123/st.zip").unwrap());
    }
}

#[test]
#[ignore = "downloads the GitHub release and integrity-locked production packages"]
fn live_source_install() {
    let base = PathBuf::from(std::env::var_os("TAVERN_INSTALL_TEST").unwrap());
    let root = base.join(format!("live-{}", OsRng.next_u64()));
    let task = Install {
        env_id: "demo".into(),
        root: root.clone(),
        cache: base.join("cache"),
        target: TargetSpec::windows_x64(),
        urls: vec![],
        offline: None,
        source: true,
        mirror: false,
    };
    task.start(|| {}).unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let state = JOB.lock().unwrap().clone().unwrap();
        println!(
            "{} {}/{} {:?}",
            state.phase, state.received, state.total, state.error
        );
        if !state.busy {
            assert_eq!(state.phase, "done");
            break;
        }
    }
    assert!(root.join("stock/server.js").is_file());
    println!("{}", root.display());
}
