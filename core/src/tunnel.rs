//! Low-latency 1-RTT application-layer encrypted stream for Tavern Launcher LAN/hotspot pairing.
//!
//! Handshake:
//! 1. Client -> Server: `TLENC01\n` || client_x25519_pub(32) || client_nonce(32)
//! 2. Server -> Client: server_x25519_pub(32) || server_nonce(32) || host_id_len(2 BE)
//!    || host_id || host_ed25519_pub(32) || ed25519_sig(64)
//! 3. Both sides verify/pin the host's Ed25519 identity over the handshake transcript and derive
//!    directional ChaCha20-Poly1305 AEAD keys via HKDF-SHA256.
//! 4. All subsequent bytes (pairing requests, auth challenges, control calls, HTTP, binary uploads,
//!    SSE streams, and WebSockets) flow transparently through authenticated AEAD frames.

use std::io::{self, Read, Write};
use std::net::TcpStream;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};

use crate::error::{CoreError, ErrorCode};
use crate::pairing::HostIdentity;

pub const TUNNEL_MAGIC: &[u8; 8] = b"TLENC01\n";
const MAX_FRAME_PLAIN: usize = 32 * 1024;
const AEAD_TAG_LEN: usize = 16;
const MAX_FRAME_CIPHER: usize = MAX_FRAME_PLAIN + AEAD_TAG_LEN;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct VerifiedPeerHost {
    pub host_id: String,
    pub host_public_key_base64: String,
}

struct DirectionalCipher {
    cipher: ChaCha20Poly1305,
    iv_prefix: [u8; 4],
    seq: u64,
}

impl DirectionalCipher {
    fn new(key_bytes: [u8; 32], iv_prefix: [u8; 4]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(&key_bytes)),
            iv_prefix,
            seq: 0,
        }
    }

    fn next_nonce(&mut self) -> io::Result<([u8; 12], [u8; 8])> {
        let seq_bytes = self.seq.to_be_bytes();
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| io::Error::other("tunnel sequence overflow"))?;
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&self.iv_prefix);
        nonce[4..].copy_from_slice(&seq_bytes);
        Ok((nonce, seq_bytes))
    }

    fn encrypt(&mut self, plain: &[u8]) -> io::Result<Vec<u8>> {
        let (nonce, aad) = self.next_nonce()?;
        self.cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plain,
                    aad: &aad,
                },
            )
            .map_err(|_| io::Error::other("tunnel encrypt failed"))
    }

    fn decrypt(&mut self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
        let (nonce, aad) = self.next_nonce()?;
        self.cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "tunnel decrypt/auth failed"))
    }
}

pub struct EncryptedReader<R> {
    inner: R,
    recv: DirectionalCipher,
    buf: Vec<u8>,
    pos: usize,
}

impl<R: Read> EncryptedReader<R> {
    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for EncryptedReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos < self.buf.len() {
            let avail = &self.buf[self.pos..];
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            return Ok(n);
        }
        let mut len_buf = [0u8; 4];
        if !read_exact_or_eof(&mut self.inner, &mut len_buf)? {
            return Ok(0);
        }
        let frame_len = u32::from_be_bytes(len_buf) as usize;
        if !(AEAD_TAG_LEN..=MAX_FRAME_CIPHER).contains(&frame_len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid encrypted frame length",
            ));
        }
        let mut cipher_buf = vec![0u8; frame_len];
        self.inner.read_exact(&mut cipher_buf)?;
        self.buf = self.recv.decrypt(&cipher_buf)?;
        self.pos = 0;
        if self.buf.is_empty() {
            return Ok(0);
        }
        let n = self.buf.len().min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.pos = n;
        Ok(n)
    }
}

pub struct EncryptedWriter<W> {
    inner: W,
    send: DirectionalCipher,
}

impl<W: Write> EncryptedWriter<W> {
    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for EncryptedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let chunk = &data[..data.len().min(MAX_FRAME_PLAIN)];
        let cipher = self.send.encrypt(chunk)?;
        let len = (cipher.len() as u32).to_be_bytes();
        self.inner.write_all(&len)?;
        self.inner.write_all(&cipher)?;
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Full-duplex AEAD encrypted stream wrapping a `TcpStream` (or any `Read + Write`).
pub struct EncryptedStream<S> {
    reader: EncryptedReader<S>,
    writer: EncryptedWriter<S>,
    pub peer_host: Option<VerifiedPeerHost>,
}

impl EncryptedStream<TcpStream> {
    pub fn set_timeouts(&self, timeout: Option<std::time::Duration>) {
        let _ = self.reader.inner.set_read_timeout(timeout);
        let _ = self.writer.inner.set_write_timeout(timeout);
    }

    pub fn split(self) -> (EncryptedReader<TcpStream>, EncryptedWriter<TcpStream>) {
        (self.reader, self.writer)
    }

    pub fn server_handshake(mut stream: TcpStream, host: &HostIdentity) -> Result<Self, CoreError> {
        let mut client_hello = [0u8; 8 + 32 + 32];
        stream
            .read_exact(&mut client_hello)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("读取加密握手失败: {e}")))?;
        if &client_hello[..8] != TUNNEL_MAGIC {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "无效的加密通道协议头",
            ));
        }
        let client_pub = &client_hello[8..40];
        let client_nonce = &client_hello[40..72];

        let rng = SystemRandom::new();
        let server_priv = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| CoreError::new(ErrorCode::IoError, "生成临时密钥失败"))?;
        let server_pub_obj = server_priv
            .compute_public_key()
            .map_err(|_| CoreError::new(ErrorCode::IoError, "计算临时公钥失败"))?;
        let server_pub = server_pub_obj.as_ref();

        let mut server_nonce = [0u8; 32];
        OsRng.fill_bytes(&mut server_nonce);

        let host_signing = decode_signing_key(&host.secret_key_base64)?;
        let host_pub_bytes = host_signing.verifying_key().to_bytes();
        let host_id_bytes = host.host_id.as_bytes();
        if host_id_bytes.len() > 256 {
            return Err(CoreError::new(ErrorCode::InvalidJson, "主机 ID 过长"));
        }

        let transcript = compute_transcript(
            client_pub,
            client_nonce,
            server_pub,
            &server_nonce,
            host_id_bytes,
            &host_pub_bytes,
        );
        let sig = host_signing.sign(&transcript);

        let mut server_hello = Vec::with_capacity(32 + 32 + 2 + host_id_bytes.len() + 32 + 64);
        server_hello.extend_from_slice(server_pub);
        server_hello.extend_from_slice(&server_nonce);
        server_hello.extend_from_slice(&(host_id_bytes.len() as u16).to_be_bytes());
        server_hello.extend_from_slice(host_id_bytes);
        server_hello.extend_from_slice(&host_pub_bytes);
        server_hello.extend_from_slice(&sig.to_bytes());

        stream
            .write_all(&server_hello)
            .and_then(|_| stream.flush())
            .map_err(|e| {
                CoreError::new(ErrorCode::IoError, format!("发送加密握手响应失败: {e}"))
            })?;

        let shared = agreement::agree_ephemeral(
            server_priv,
            &UnparsedPublicKey::new(&X25519, client_pub),
            |ss| ss.to_vec(),
        )
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "X25519 密钥协商失败"))?;

        let keys = derive_keys(&transcript, &shared);
        let write_clone = stream.try_clone().map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("复制加密通道句柄失败: {e}"))
        })?;
        Ok(Self {
            reader: EncryptedReader {
                inner: stream,
                recv: DirectionalCipher::new(keys.c2s_key, keys.c2s_iv),
                buf: Vec::new(),
                pos: 0,
            },
            writer: EncryptedWriter {
                inner: write_clone,
                send: DirectionalCipher::new(keys.s2c_key, keys.s2c_iv),
            },
            peer_host: None,
        })
    }

    pub fn client_handshake(
        mut stream: TcpStream,
        expected_host_pubkey_b64: Option<&str>,
    ) -> Result<Self, CoreError> {
        let rng = SystemRandom::new();
        let client_priv = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| CoreError::new(ErrorCode::IoError, "生成客户端临时密钥失败"))?;
        let client_pub_obj = client_priv
            .compute_public_key()
            .map_err(|_| CoreError::new(ErrorCode::IoError, "计算客户端临时公钥失败"))?;
        let client_pub = client_pub_obj.as_ref();

        let mut client_nonce = [0u8; 32];
        OsRng.fill_bytes(&mut client_nonce);

        let mut client_hello = Vec::with_capacity(8 + 32 + 32);
        client_hello.extend_from_slice(TUNNEL_MAGIC);
        client_hello.extend_from_slice(client_pub);
        client_hello.extend_from_slice(&client_nonce);
        stream
            .write_all(&client_hello)
            .and_then(|_| stream.flush())
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("发送加密握手失败: {e}")))?;

        let mut head = [0u8; 32 + 32 + 2];
        stream
            .read_exact(&mut head)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("读取服务端握手失败: {e}")))?;
        let server_pub = &head[..32];
        let server_nonce = &head[32..64];
        let host_id_len = u16::from_be_bytes([head[64], head[65]]) as usize;
        if host_id_len == 0 || host_id_len > 256 {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "服务端主机 ID 长度无效",
            ));
        }

        let mut host_id_bytes = vec![0u8; host_id_len];
        let mut host_pub_bytes = [0u8; 32];
        let mut sig_bytes = [0u8; 64];
        stream
            .read_exact(&mut host_id_bytes)
            .and_then(|_| stream.read_exact(&mut host_pub_bytes))
            .and_then(|_| stream.read_exact(&mut sig_bytes))
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("读取主机签名失败: {e}")))?;

        let host_id = String::from_utf8(host_id_bytes)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "主机 ID 编码无效"))?;
        let observed_pub_b64 = BASE64_STANDARD.encode(host_pub_bytes);

        if let Some(expected) = expected_host_pubkey_b64 {
            if expected.trim() != observed_pub_b64 {
                return Err(CoreError::new(
                    ErrorCode::HostIdentityChanged,
                    "目标电脑公钥与扫码/已配对记录不一致，已拦截潜在中间人连接",
                ));
            }
        }

        let verifying = VerifyingKey::from_bytes(&host_pub_bytes)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "主机公钥格式无效"))?;
        let sig = Signature::from_bytes(&sig_bytes);
        let transcript = compute_transcript(
            client_pub,
            &client_nonce,
            server_pub,
            server_nonce,
            host_id.as_bytes(),
            &host_pub_bytes,
        );
        verifying
            .verify(&transcript, &sig)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "主机握手签名校验失败"))?;

        let shared = agreement::agree_ephemeral(
            client_priv,
            &UnparsedPublicKey::new(&X25519, server_pub),
            |ss| ss.to_vec(),
        )
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "X25519 密钥协商失败"))?;

        let keys = derive_keys(&transcript, &shared);
        let write_clone = stream.try_clone().map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("复制加密通道句柄失败: {e}"))
        })?;
        Ok(Self {
            reader: EncryptedReader {
                inner: stream,
                recv: DirectionalCipher::new(keys.s2c_key, keys.s2c_iv),
                buf: Vec::new(),
                pos: 0,
            },
            writer: EncryptedWriter {
                inner: write_clone,
                send: DirectionalCipher::new(keys.c2s_key, keys.c2s_iv),
            },
            peer_host: Some(VerifiedPeerHost {
                host_id,
                host_public_key_base64: observed_pub_b64,
            }),
        })
    }
}

impl<S: Read> Read for EncryptedStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl<S: Write> Write for EncryptedStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

struct DerivedKeys {
    c2s_key: [u8; 32],
    s2c_key: [u8; 32],
    c2s_iv: [u8; 4],
    s2c_iv: [u8; 4],
}

fn compute_transcript(
    client_pub: &[u8],
    client_nonce: &[u8],
    server_pub: &[u8],
    server_nonce: &[u8],
    host_id: &[u8],
    host_pub: &[u8],
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(TUNNEL_MAGIC);
    h.update(client_pub);
    h.update(client_nonce);
    h.update(server_pub);
    h.update(server_nonce);
    h.update(host_id);
    h.update(host_pub);
    h.finalize().into()
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn derive_keys(transcript: &[u8; 32], shared_secret: &[u8]) -> DerivedKeys {
    let prk = hmac_sha256(transcript, shared_secret);
    let c2s_key = hmac_sha256(&prk, b"tavern-tunnel-c2s-key\x01");
    let s2c_key = hmac_sha256(&prk, b"tavern-tunnel-s2c-key\x01");
    let c2s_iv_full = hmac_sha256(&prk, b"tavern-tunnel-c2s-iv\x01");
    let s2c_iv_full = hmac_sha256(&prk, b"tavern-tunnel-s2c-iv\x01");
    let mut c2s_iv = [0u8; 4];
    let mut s2c_iv = [0u8; 4];
    c2s_iv.copy_from_slice(&c2s_iv_full[..4]);
    s2c_iv.copy_from_slice(&s2c_iv_full[..4]);
    DerivedKeys {
        c2s_key,
        s2c_key,
        c2s_iv,
        s2c_iv,
    }
}

fn decode_signing_key(b64: &str) -> Result<SigningKey, CoreError> {
    let raw = BASE64_STANDARD
        .decode(b64.trim())
        .map_err(|e| CoreError::new(ErrorCode::SignatureInvalid, format!("私钥编码错误: {e}")))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "Ed25519 私钥必须为 32 字节"))?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => {
                if got == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated encrypted frame header",
                ));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn encrypted_tunnel_roundtrip_and_mitm_pin_rejection() {
        let host = HostIdentity::generate("My-PC");
        let wrong_host = HostIdentity::generate("Impostor-PC");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host_srv = host.clone();
        let srv = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let mut tun = EncryptedStream::server_handshake(sock, &host_srv).unwrap();
            let mut req = vec![0u8; 80_000];
            tun.read_exact(&mut req).unwrap();
            tun.write_all(&req).unwrap();
            tun.flush().unwrap();
        });

        let sock = TcpStream::connect(addr).unwrap();
        let mut cli =
            EncryptedStream::client_handshake(sock, Some(&host.public_key_base64)).unwrap();
        assert_eq!(cli.peer_host.as_ref().unwrap().host_id, host.host_id);
        let payload: Vec<u8> = (0..80_000).map(|i| (i % 251) as u8).collect();
        cli.write_all(&payload).unwrap();
        cli.flush().unwrap();
        let mut echoed = vec![0u8; payload.len()];
        cli.read_exact(&mut echoed).unwrap();
        assert_eq!(echoed, payload);
        srv.join().unwrap();

        // Pin mismatch rejects connection
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let host_srv2 = host.clone();
        let srv2 = thread::spawn(move || {
            let (sock, _) = listener2.accept().unwrap();
            let _ = EncryptedStream::server_handshake(sock, &host_srv2);
        });
        let sock2 = TcpStream::connect(addr2).unwrap();
        let err = EncryptedStream::client_handshake(sock2, Some(&wrong_host.public_key_base64))
            .err()
            .expect("pin mismatch must fail");
        assert_eq!(err.code, ErrorCode::HostIdentityChanged);
        srv2.join().unwrap();
    }
}
