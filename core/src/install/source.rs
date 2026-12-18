//! Reproduce the pinned b1 stock tree from the official release archive and
//! integrity-locked production tarballs, without invoking npm or lifecycle scripts.
use super::{
    download_with_policy, invalid, phase, progress, storage, DownloadError, DownloadPolicy,
};
use crate::bundle::{compute_files_digest, hash_file_sha256};
use crate::error::CoreError;
use crate::manifest::BundleManifest;
use crate::path_guard::normalize_relative_path;
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const SOURCE_BYTES: u64 = 38439217;
const SOURCE_HASH: &str = "22dfde5b0476dcefba9ca05eaea6670528c3a810db214f17fcb0d6c259588530";
const PREFIX: &str = "SillyTavern-1.19.1/";
const LOW_SPEED_THRESHOLD_BPS: u64 = 150 * 1024;
const NPM: &str = "https://registry.npmjs.org/";
const MIRROR: &str = "https://registry.npmmirror.com/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MirrorNode {
    name: &'static str,
    url: &'static str,
}

const GITHUB: MirrorNode = MirrorNode {
    name: "GitHub",
    url: "https://codeload.github.com/SillyTavern/SillyTavern/zip/refs/tags/1.19.1",
};
const EDGEONE: MirrorNode = MirrorNode {
    name: "EdgeOne 镜像",
    url: "https://edgeone.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip",
};
const CDN: MirrorNode = MirrorNode {
    name: "CDN 镜像",
    url: "https://cdn.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip",
};
const GH_PROXY: MirrorNode = MirrorNode {
    name: "GH-Proxy 镜像",
    url: "https://gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip",
};

fn ordered_nodes(mirror: bool) -> [MirrorNode; 4] {
    if mirror {
        [EDGEONE, CDN, GH_PROXY, GITHUB]
    } else {
        [GITHUB, EDGEONE, CDN, GH_PROXY]
    }
}

pub(super) fn cached(cache: &Path) -> bool {
    cache.join("source-1.19.1.zip").is_file() && cache.join("deps-b1.complete").is_file()
}

fn fetch_with_gear_shift(
    nodes: &[MirrorNode],
    file: &Path,
    tmp: &Path,
    total: u64,
    expected_hash: &str,
    fast_policy: DownloadPolicy,
    unlimited_policy: DownloadPolicy,
) -> Result<PathBuf, CoreError> {
    let mut reason = String::new();
    let mut slow_candidates: Vec<(MirrorNode, u64)> = Vec::new();
    let mut attempt = 0usize;

    for (idx, node) in nodes.iter().copied().enumerate() {
        attempt += 1;
        let is_last_without_fallback = idx + 1 == nodes.len() && slow_candidates.is_empty();
        let policy = if is_last_without_fallback {
            unlimited_policy
        } else {
            fast_policy
        };
        progress(|j| {
            j.attempt = attempt;
            j.provider = node.name;
            j.total = total;
        });
        match download_with_policy(node.url, tmp, total, policy) {
            Ok(()) => {
                phase("verifying");
                if hash_file_sha256(tmp)?.1 == expected_hash {
                    progress(|j| j.notice = None);
                    fs::rename(tmp, file).map_err(storage)?;
                    return Ok(file.to_path_buf());
                }
                let _ = fs::remove_file(tmp);
                reason = format!("{} 返回的发行源码校验不一致。", node.name);
                progress(|j| j.notice = Some(reason.clone()));
            }
            Err(DownloadError::Slow { avg_bps, message }) => {
                slow_candidates.push((node, avg_bps));
                let next_hint = nodes
                    .get(idx + 1)
                    .map(|n| format!("自动切换至 {}", n.name))
                    .unwrap_or_else(|| "准备选择实测最快节点继续".to_string());
                reason = message;
                progress(|j| {
                    j.notice = Some(format!(
                        "{} 速率偏低（{} KB/s），{}",
                        node.name,
                        avg_bps / 1024,
                        next_hint
                    ));
                });
            }
            Err(DownloadError::Failed(msg)) => {
                reason = format!("{}：{}", node.name, msg);
                if let Some(next) = nodes.get(idx + 1) {
                    progress(|j| {
                        j.notice = Some(format!("{} 暂不可用，切换至 {}", node.name, next.name));
                    });
                }
            }
        }
    }

    // Weak-network fallback: if every node triggered low-speed gear shift, finish on the fastest measured node.
    if let Some((best_node, best_bps)) = slow_candidates.into_iter().max_by_key(|(_, bps)| *bps) {
        attempt += 1;
        progress(|j| {
            j.attempt = attempt;
            j.provider = best_node.name;
            j.total = total;
            j.notice = Some(format!(
                "弱网兜底：使用实测较快的 {}（约 {} KB/s）继续下载",
                best_node.name,
                best_bps / 1024
            ));
        });
        match download_with_policy(best_node.url, tmp, total, unlimited_policy) {
            Ok(()) => {
                phase("verifying");
                if hash_file_sha256(tmp)?.1 == expected_hash {
                    progress(|j| j.notice = None);
                    fs::rename(tmp, file).map_err(storage)?;
                    return Ok(file.to_path_buf());
                }
                let _ = fs::remove_file(tmp);
                reason = format!("{} 返回的发行源码校验不一致。", best_node.name);
            }
            Err(err) => {
                reason = format!("{}：{}", best_node.name, err.message());
            }
        }
    }

    Err(invalid(format!(
        "无法获取官方 1.19.1 源码：{reason} 可稍后重试或离线导入。"
    )))
}

fn source_archive(cache: &Path, mirror: bool) -> Result<PathBuf, CoreError> {
    let file = cache.join("source-1.19.1.zip");
    let tmp = cache.join("source-1.19.1.part");
    if file.is_file() && hash_file_sha256(&file)?.1 == SOURCE_HASH {
        return Ok(file);
    }
    let nodes = ordered_nodes(mirror);
    let fast_policy = DownloadPolicy {
        connect_timeout: Duration::from_secs(8),
        response_timeout: Duration::from_secs(12),
        read_timeout: Duration::from_secs(15),
        min_rate_bps: Some(LOW_SPEED_THRESHOLD_BPS),
        warmup: Duration::from_secs(5),
        window: Duration::from_secs(5),
    };
    let unlimited_policy = DownloadPolicy::default();
    fetch_with_gear_shift(
        &nodes,
        &file,
        &tmp,
        SOURCE_BYTES,
        SOURCE_HASH,
        fast_policy,
        unlimited_policy,
    )
}

struct Tree<'a> {
    root: &'a Path,
    hashes: BTreeMap<String, String>,
    seen: HashSet<String>,
    remaining: u64,
}

impl Tree<'_> {
    fn write(&mut self, rel: &str, mut input: impl Read) -> Result<(), CoreError> {
        let rel = normalize_relative_path(rel)?;
        if !self.seen.insert(rel.to_lowercase()) {
            // Some pinned archives contain both ./dist/index.js and dist/index.js.
            // Accept only byte-identical aliases, never overwrite a file.
            let mut digest = Sha256::new();
            std::io::copy(&mut input.take(16 * 1024 * 1024), &mut digest).map_err(storage)?;
            if self.hashes.get(&format!("stock/{rel}")) == Some(&hex::encode(digest.finalize())) {
                return Ok(());
            }
            return Err(invalid(format!("重复的文件路径：{rel}")));
        }
        let dest = self.root.join(&rel);
        fs::create_dir_all(dest.parent().unwrap()).map_err(storage)?;
        let mut out = File::create_new(&dest).map_err(storage)?;
        let mut hash = Sha256::new();
        let mut buf = [0u8; 32768];
        loop {
            let n = input.read(&mut buf).map_err(storage)?;
            if n == 0 {
                break;
            }
            self.remaining = self
                .remaining
                .checked_sub(n as u64)
                .ok_or_else(|| invalid("解压大小超出清单"))?;
            out.write_all(&buf[..n]).map_err(storage)?;
            hash.update(&buf[..n]);
        }
        self.hashes
            .insert(format!("stock/{rel}"), hex::encode(hash.finalize()));
        Ok(())
    }
    fn unpack_npm(&mut self, dir: &str, archive: &Path) -> Result<(), CoreError> {
        let mut tar = tar::Archive::new(GzDecoder::new(File::open(archive).map_err(storage)?));
        for raw in tar.entries().map_err(storage)? {
            let item = raw.map_err(storage)?;
            let kind = item.header().entry_type();
            if kind.is_dir() || kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
                continue;
            }
            if !item.header().entry_type().is_file() {
                return Err(invalid("拒绝依赖包中的特殊文件"));
            }
            let path = String::from_utf8(item.path_bytes().to_vec())
                .map_err(|_| invalid("依赖路径编码错误"))?;
            let (_, name) = path
                .split_once('/')
                .ok_or_else(|| invalid("依赖路径缺少目录"))?;
            // Match npm's ignore-file rename and bin shebang normalization in b1.
            let name = if name == ".gitignore" {
                ".npmignore"
            } else {
                name
            };
            let rel = format!("{dir}/{name}");
            if name.starts_with("bin/") && name.ends_with(".js") && item.size() < 1024 * 1024 {
                let mut data = Vec::new();
                item.take(1024 * 1024)
                    .read_to_end(&mut data)
                    .map_err(storage)?;
                if data.starts_with(b"#!") {
                    if let Some(i) = data.iter().position(|v| *v == b'\n') {
                        if data[i - 1] == b'\r' {
                            data.remove(i - 1);
                        }
                    }
                }
                self.write(&rel, data.as_slice())?;
            } else {
                self.write(&rel, item)?;
            }
        }
        Ok(())
    }
}
struct Package {
    suffix: String,
    sha: Vec<u8>,
    path: PathBuf,
}

fn valid_file(p: &Path, expected: &[u8]) -> bool {
    let Ok(mut f) = File::open(p) else {
        return false;
    };
    let mut hash = Sha512::new();
    std::io::copy(&mut f, &mut hash).is_ok() && &hash.finalize()[..] == expected
}

fn fetch_npm(agent: &ureq::Agent, p: &Package, mirror: bool) -> Result<(), CoreError> {
    if valid_file(&p.path, &p.sha) {
        return Ok(());
    }
    let tmp = p.path.with_extension("part");
    let sources = if mirror {
        [MIRROR, NPM, MIRROR, NPM]
    } else {
        [NPM, MIRROR, NPM, MIRROR]
    };
    for (idx, source) in sources.iter().enumerate() {
        if idx > 0 {
            std::thread::sleep(Duration::from_millis(idx as u64 * 300))
        }
        let url = format!("{source}{}", p.suffix);
        let Ok(mut response) = agent.get(&url).header("Accept-Encoding", "identity").call() else {
            continue;
        };
        if response.status() != 200 {
            continue;
        }
        let mut out = File::create(&tmp).map_err(storage)?;
        let result = std::io::copy(
            &mut response.body_mut().as_reader().take(64 * 1024 * 1024),
            &mut out,
        );
        drop(out);
        if result.is_ok() && valid_file(&tmp, &p.sha) {
            fs::rename(&tmp, &p.path).map_err(storage)?;
            return Ok(());
        }
    }
    let _ = fs::remove_file(tmp);
    Err(invalid(format!(
        "依赖 {} 下载或校验失败。重试将复用已校验的依赖。",
        p.suffix
    )))
}

fn dependencies(cache: &Path, tree: &mut Tree<'_>, mirror: bool) -> Result<(), CoreError> {
    let mut lock: Value =
        serde_json::from_slice(&fs::read(tree.root.join("package-lock.json")).map_err(storage)?)
            .map_err(|_| invalid("依赖清单损坏"))?;
    let packages = lock["packages"]
        .as_object_mut()
        .ok_or_else(|| invalid("依赖清单为空"))?;
    packages.retain(|name, v| !name.is_empty() && v["dev"] != true);
    let dir = cache.join("npm");
    fs::create_dir_all(&dir).map_err(storage)?;
    let mut unique = BTreeMap::new();
    let mut entries = Vec::new();
    for (name, meta) in packages.iter() {
        let suffix = meta["resolved"]
            .as_str()
            .and_then(|s| s.strip_prefix(NPM))
            .ok_or_else(|| invalid("依赖地址不符合锁文件"))?;
        let b64 = meta["integrity"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha512-"))
            .ok_or_else(|| invalid("依赖缺少 SHA-512"))?;
        let sha = STANDARD
            .decode(b64)
            .map_err(|_| invalid("依赖校验字段无效"))?;
        let path = dir.join(format!("{}.tgz", hex::encode(&sha[..24])));
        entries.push((name.clone(), path.clone()));
        unique.entry(path.clone()).or_insert(Package {
            suffix: suffix.into(),
            sha,
            path,
        });
    }
    let jobs: Vec<_> = unique.into_values().collect();
    let mut buf = Vec::new();
    lock.serialize(&mut serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b"    "),
    ))
    .map_err(|_| invalid("无法生成依赖清单"))?;
    buf.push(b'\n');
    tree.write("node_modules/.package-lock.json", buf.as_slice())?;
    phase("dependencies");
    progress(|j| {
        j.received = 0;
        j.total = jobs.len() as u64;
        j.provider = "npm";
        j.attempt = 0;
    });
    super::init_tls();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(12)))
        .timeout_resolve(Some(Duration::from_secs(12)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(25)))
        .build()
        .into();
    let next = AtomicUsize::new(0);
    let start = Instant::now();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..6 {
            workers.push(scope.spawn(|| -> Result<(), CoreError> {
                while let Some(p) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = fetch_npm(&agent, p, mirror) {
                        next.store(jobs.len(), Ordering::Relaxed);
                        return Err(e);
                    }
                    progress(|j| {
                        j.received += 1;
                        j.rate = (j.received as f64 * 1000.
                            / start.elapsed().as_secs_f64().max(0.1))
                            as u64;
                    });
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| invalid("依赖线程异常"))??;
        }
        Ok::<_, CoreError>(())
    })?;
    phase("unpacking");
    progress(|j| {
        j.received = 0;
        j.total = entries.len() as u64;
    });
    for (name, path) in entries {
        tree.unpack_npm(&name, &path)?;
        progress(|j| j.received += 1);
    }
    Ok(())
}

pub(super) fn assemble(
    cache: &Path,
    dest: &Path,
    m: &BundleManifest,
    mirror: bool,
) -> Result<(), CoreError> {
    let archive = source_archive(cache, mirror)?;
    phase("extracting");
    let stock = dest.join("stock");
    let mut tree = Tree {
        root: &stock,
        remaining: m.extracted_size,
        seen: HashSet::new(),
        hashes: BTreeMap::new(),
    };
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(storage)?)
        .map_err(|_| invalid("源码 ZIP 无效"))?;
    for i in 0..zip.len() {
        let item = zip.by_index(i).map_err(|_| invalid("源码文件损坏"))?;
        if item.is_dir() {
            continue;
        }
        let name = item
            .name()
            .strip_prefix(PREFIX)
            .ok_or_else(|| invalid("源码版本不正确"))?
            .to_owned();
        tree.write(&name, item)?;
    }
    // git archive and codeload may use different ZIP compression. Check all
    // unpacked sources, including the lockfile, before using any network URL.
    if compute_files_digest(&tree.hashes)
        != "583c4243c2b11812932602b76575671e0ca8f1c7bda03c60836f43bfd14bff80"
    {
        return Err(invalid("源码文件与 1.19.1 标签不符，已中止安装。"));
    }
    dependencies(cache, &mut tree, mirror)?;
    phase("verifying");
    if tree.remaining != 0 || compute_files_digest(&tree.hashes) != m.files_digest_sha256 {
        return Err(invalid(format!(
            "安装结果与签名清单不一致，已中止。剩余字节 {}，文件数 {}",
            tree.remaining,
            tree.hashes.len()
        )));
    }
    fs::write(cache.join("deps-b1.complete"), m.sha256.as_bytes()).map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn mirror_order_removes_gitclone_and_sets_primary_plus_two_backups() {
        let official_first = ordered_nodes(false);
        assert_eq!(
            official_first.map(|n| n.name),
            ["GitHub", "EdgeOne 镜像", "CDN 镜像", "GH-Proxy 镜像"]
        );
        let mirror_first = ordered_nodes(true);
        assert_eq!(
            mirror_first.map(|n| n.name),
            ["EdgeOne 镜像", "CDN 镜像", "GH-Proxy 镜像", "GitHub"]
        );
        for node in official_first {
            assert!(!node.url.contains("gitclone.com"));
        }
    }

    #[test]
    fn low_speed_triggers_gear_shift_to_fast_mirror() {
        let payload = vec![0x5Au8; 64 * 1024];
        let expected_hash = hex::encode(Sha256::digest(&payload));

        // Node 1: slow server (~20 KB/s)
        let slow_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_hits = Arc::new(AtomicUsize::new(0));
        let slow_hits_bg = Arc::clone(&slow_hits);
        let slow_payload = payload.clone();
        let slow_handle = thread::spawn(move || {
            if let Ok((mut s, _)) = slow_listener.accept() {
                slow_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut req_buf = [0u8; 1024];
                let _ = s.read(&mut req_buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slow_payload.len()
                );
                let _ = s.write_all(head.as_bytes());
                for chunk in slow_payload.chunks(2048) {
                    if s.write_all(chunk).is_err() {
                        break;
                    }
                    let _ = s.flush();
                    thread::sleep(Duration::from_millis(80));
                }
            }
        });

        // Node 2: fast server (supports 200 full body even when Range is sent)
        let fast_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fast_addr = fast_listener.local_addr().unwrap();
        let fast_hits = Arc::new(AtomicUsize::new(0));
        let fast_hits_bg = Arc::clone(&fast_hits);
        let fast_payload = payload.clone();
        let fast_handle = thread::spawn(move || {
            if let Ok((mut s, _)) = fast_listener.accept() {
                fast_hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut req_buf = [0u8; 1024];
                let _ = s.read(&mut req_buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    fast_payload.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&fast_payload);
                let _ = s.flush();
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "tavern-gear-shift-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("out.zip");
        let tmp = dir.join("out.part");

        let slow_url: &'static str =
            Box::leak(format!("http://{slow_addr}/slow.zip").into_boxed_str());
        let fast_url: &'static str =
            Box::leak(format!("http://{fast_addr}/fast.zip").into_boxed_str());
        let nodes = [
            MirrorNode {
                name: "SlowPrimary",
                url: slow_url,
            },
            MirrorNode {
                name: "FastBackup",
                url: fast_url,
            },
        ];
        let fast_policy = DownloadPolicy {
            connect_timeout: Duration::from_secs(3),
            response_timeout: Duration::from_secs(3),
            read_timeout: Duration::from_secs(3),
            min_rate_bps: Some(150 * 1024),
            warmup: Duration::from_millis(120),
            window: Duration::from_millis(200),
        };

        let result = fetch_with_gear_shift(
            &nodes,
            &file,
            &tmp,
            payload.len() as u64,
            &expected_hash,
            fast_policy,
            DownloadPolicy::default(),
        )
        .expect("should switch from slow primary to fast backup");
        assert_eq!(result, file);
        assert_eq!(slow_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fast_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&file).unwrap(), payload);

        let _ = slow_handle.join();
        let _ = fast_handle.join();
        let _ = fs::remove_dir_all(&dir);
    }
}
