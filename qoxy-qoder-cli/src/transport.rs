//! 底层 HTTP/TLS 传输抽象与基于 `wreq`（BoringSSL `Bun/1.4.4` 指纹）的默认实现
//!
//! 职责边界：
//! - 定义与上游业务完全无关的纯 HTTP 报文模型（[`Method`] / [`Request`] / [`Response`]）与 [`Transport`] trait；
//! - 隔离 `wreq` 与 BoringSSL 细节，保证 L3 TLS `ClientHello` 指纹与 L2 HTTP/1.1 线级 Header 顺序对齐 `Bun/1.4.4`。

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt};
use serde::de::DeserializeOwned;
use wreq::header::{HeaderMap, HeaderName, HeaderValue, OrigHeaderMap};
use wreq::tls::{AlpnProtocol, TlsOptions, TlsVersion};
use wreq::{Client, ClientBuilder};

use crate::Error;

const BUN_USER_AGENT: &str = "Bun/1.4.4";
const DEFAULT_ACCEPT: &str = "*/*";
const DEFAULT_ACCEPT_ENCODING: &str = "gzip, deflate, br, zstd";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

// 实测 `Bun/1.4.4` BoringSSL `ClientHello` 的 17 项 Cipher Suites（严格按序）
const BUN_CIPHER_LIST: &str = concat!(
    "TLS_AES_128_GCM_SHA256:",
    "TLS_AES_256_GCM_SHA384:",
    "TLS_CHACHA20_POLY1305_SHA256:",
    "ECDHE-ECDSA-AES128-GCM-SHA256:",
    "ECDHE-RSA-AES128-GCM-SHA256:",
    "ECDHE-ECDSA-AES256-GCM-SHA384:",
    "ECDHE-RSA-AES256-GCM-SHA384:",
    "ECDHE-ECDSA-CHACHA20-POLY1305:",
    "ECDHE-RSA-CHACHA20-POLY1305:",
    "ECDHE-ECDSA-AES128-SHA:",
    "ECDHE-RSA-AES128-SHA:",
    "ECDHE-ECDSA-AES256-SHA:",
    "ECDHE-RSA-AES256-SHA:",
    "AES128-GCM-SHA256:",
    "AES256-GCM-SHA384:",
    "AES128-SHA:",
    "AES256-SHA"
);

// 实测 `Bun/1.4.4` Supported Groups（4 项，含后量子混合密钥交换 `X25519MLKEM768`）
const BUN_CURVES_LIST: &str = "X25519MLKEM768:X25519:P-256:P-384";

// 实测 `Bun/1.4.4` Signature Algorithms（11 项，严格按序）
const BUN_SIGALGS_LIST: &str = concat!(
    "ecdsa_secp256r1_sha256:",
    "rsa_pss_rsae_sha256:",
    "rsa_pkcs1_sha256:",
    "ecdsa_secp384r1_sha384:",
    "rsa_pss_rsae_sha384:",
    "rsa_pkcs1_sha384:",
    "rsa_pss_rsae_sha512:",
    "rsa_pkcs1_sha512:",
    "ed25519:",
    "ecdsa_secp521r1_sha512:",
    "rsa_pkcs1_sha1"
);

/// 字节流响应体类型别名
pub(crate) type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>>;

/// HTTP 请求方法
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    Get,
    Post,
}

/// 大小写不敏感、保序去重的 HTTP 请求头集合（同名后写覆盖先写并保留最后一次的大小写）
#[derive(Debug, Clone, Default)]
pub(crate) struct Headers {
    fields: Vec<(String, String)>,
    indices: HashMap<String, usize>,
}

/// 纯数据 HTTP 请求报文（与底层传输实现及业务协议完全解耦）
#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub(crate) url: String,
    pub(crate) body: Option<Bytes>,
    pub(crate) method: Method,
    pub(crate) headers: Headers,
}

/// 底层 HTTP 响应抽象（彻底隔离 `wreq::Response`）
pub(crate) struct Response {
    status: u16,
    stream: ByteStream,
}

/// 底层 HTTP 传输端口（crate 内部隔离 `wreq` 与测试桩）
#[async_trait]
pub(crate) trait Transport: Send + Sync {
    /// 发送单次 HTTP 请求并返回原始响应
    async fn send(&self, req: Request) -> Result<Response, Error>;
}

/// 共享底层 HTTP/TLS 传输客户端（基于 `wreq` BoringSSL `Bun/1.4.4` 指纹，可低成本 `Clone` 共享连接池）
#[derive(Clone)]
pub struct HttpTransport {
    inner: Arc<dyn Transport>,
}

/// 基于 `wreq`（BoringSSL `Bun/1.4.4` 指纹）的传输实现
struct WreqTransport {
    client: Client,
}

impl HttpTransport {
    /// 使用默认选项（遵循系统代理）构造共享传输实例
    ///
    /// # Errors
    ///
    /// 底层 TLS/HTTP 客户端构建失败时返回 [`Error::BuildClient`]
    pub fn new() -> Result<Self, Error> {
        let client = new_client_builder().build().map_err(|err| Error::BuildClient(Box::new(err)))?;
        Ok(Self {
            inner: Arc::new(WreqTransport { client }),
        })
    }

    pub(crate) async fn send(&self, req: Request) -> Result<Response, Error> {
        self.inner.send(req).await
    }
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport").finish_non_exhaustive()
    }
}

#[async_trait]
impl Transport for WreqTransport {
    async fn send(&self, req: Request) -> Result<Response, Error> {
        let (headers, orig_headers) = build_ordered_headers(&req.headers, req.body.is_some())?;
        let mut builder = self.client.request(wreq::Method::from(req.method), &req.url).headers(headers).orig_headers(orig_headers);
        if let Some(payload) = req.body {
            builder = builder.body(payload);
        }
        let resp = builder.send().await.map_err(|err| Error::Request(Box::new(err)))?;
        let status = resp.status().as_u16();
        let stream = resp.bytes_stream().map_err(|err| Error::Request(Box::new(err)));
        Ok(Response::from_stream(status, Box::pin(stream)))
    }
}

impl Response {
    /// 以字节流构造响应
    pub(crate) fn from_stream(status: u16, stream: ByteStream) -> Self {
        Self { status, stream }
    }

    /// 返回 HTTP 状态码
    pub(crate) const fn status(&self) -> u16 {
        self.status
    }

    /// 返回状态码是否处于 2xx 区间
    pub(crate) const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// 读取完整响应体并按 UTF-8 解码
    pub(crate) async fn text(mut self) -> Result<String, Error> {
        let mut buf = Vec::new();
        while let Some(chunk) = self.stream.next().await {
            buf.extend_from_slice(&chunk?);
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// 校验 2xx 状态码；非 2xx 时读取响应体并返回 [`Error::HttpStatus`]
    pub(crate) async fn ensure_success(self) -> Result<(), Error> {
        if !self.is_success() {
            let status = self.status;
            let body = self.text().await.unwrap_or_default();
            return Err(Error::HttpStatus { body, status });
        }
        Ok(())
    }

    /// 校验 2xx 状态码并返回完整 UTF-8 响应文本
    pub(crate) async fn text_if_success(self) -> Result<String, Error> {
        let status = self.status;
        let is_success = self.is_success();
        let raw = self.text().await?;
        if !is_success {
            return Err(Error::HttpStatus { status, body: raw });
        }
        Ok(raw)
    }

    /// 校验 2xx 状态码并反序列化明文 JSON 响应体
    pub(crate) async fn json<T: DeserializeOwned>(self) -> Result<T, Error> {
        let raw = self.text_if_success().await?;
        serde_json::from_str(&raw).map_err(Error::Deserialize)
    }

    /// 校验 2xx 状态码并返回底层字节流
    pub(crate) async fn bytes_stream_if_success(self) -> Result<ByteStream, Error> {
        if !self.is_success() {
            let status = self.status;
            let body = self.text().await.unwrap_or_default();
            return Err(Error::HttpStatus { body, status });
        }
        Ok(self.stream)
    }
}

impl Request {
    pub(crate) fn get(url: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            url: url.into(),
            headers: Headers::new(),
            body: None,
        }
    }

    pub(crate) fn post(url: impl Into<String>) -> Self {
        Self {
            method: Method::Post,
            url: url.into(),
            headers: Headers::new(),
            body: None,
        }
    }

    pub(crate) fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    pub(crate) fn header_if_non_empty(self, name: impl Into<String>, value: &str) -> Self {
        if value.is_empty() { self } else { self.header(name, value) }
    }
}

impl Headers {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn insert(&mut self, name: String, value: String) {
        let normalized = name.to_ascii_lowercase();
        if let Some(&idx) = self.indices.get(&normalized) {
            self.fields[idx] = (name, value);
            return;
        }

        let idx = self.fields.len();
        self.fields.push((name, value));
        self.indices.insert(normalized, idx);
    }

    pub(crate) fn insert_if_absent(&mut self, name: String, value: String) {
        let normalized = name.to_ascii_lowercase();
        if self.indices.contains_key(&normalized) {
            return;
        }

        let idx = self.fields.len();
        self.fields.push((name, value));
        self.indices.insert(normalized, idx);
    }

    pub(crate) fn extend(&mut self, other: Self) {
        for (name, value) in other.fields {
            self.insert(name, value);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields.iter().map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

impl From<Method> for wreq::Method {
    fn from(method: Method) -> Self {
        match method {
            Method::Get => Self::GET,
            Method::Post => Self::POST,
        }
    }
}

fn new_client_builder() -> ClientBuilder {
    let tls_options = TlsOptions::builder()
        .alpn_protocols([AlpnProtocol::HTTP1])
        .min_tls_version(TlsVersion::TLS_1_2)
        .max_tls_version(TlsVersion::TLS_1_3)
        .grease_enabled(false)
        .permute_extensions(false)
        .renegotiation(true)
        .session_ticket(true)
        .enable_ocsp_stapling(true)
        .enable_signed_cert_timestamps(true)
        .psk_dhe_ke(true)
        .preserve_tls13_cipher_list(true)
        .cipher_list(BUN_CIPHER_LIST)
        .curves_list(BUN_CURVES_LIST)
        .sigalgs_list(BUN_SIGALGS_LIST)
        .build();
    Client::builder().http1_only().connect_timeout(CONNECT_TIMEOUT).tls_options(tls_options).gzip(true).deflate(true).brotli(true).zstd(true)
}

fn build_ordered_headers(request_headers: &Headers, has_body: bool) -> Result<(HeaderMap, OrigHeaderMap), Error> {
    let mut sorted: Vec<(&str, &str)> = request_headers.iter().collect();
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut headers = HeaderMap::with_capacity(sorted.len() + 6);
    let mut orig_headers = OrigHeaderMap::with_capacity(sorted.len() + 6);

    let mut has_connection = false;
    let mut has_user_agent = false;
    let mut has_accept = false;
    let mut has_host = false;
    let mut has_accept_encoding = false;
    let mut has_content_length = false;

    for (raw_name, raw_val) in sorted {
        let name = HeaderName::from_bytes(raw_name.as_bytes()).map_err(|source| Error::InvalidHeaderName {
            name: raw_name.to_string(),
            source: Box::new(source),
        })?;
        let val = HeaderValue::from_str(raw_val).map_err(|source| Error::InvalidHeaderValue {
            name: raw_name.to_string(),
            source: Box::new(source),
        })?;

        match name.as_str() {
            "connection" => has_connection = true,
            "user-agent" => has_user_agent = true,
            "accept" => has_accept = true,
            "host" => has_host = true,
            "accept-encoding" => has_accept_encoding = true,
            "content-length" => has_content_length = true,
            _ => {}
        }

        headers.append(name, val);
        orig_headers.insert(raw_name.to_string());
    }

    if !has_connection {
        headers.insert(HeaderName::from_static("connection"), HeaderValue::from_static("keep-alive"));
        orig_headers.insert("Connection");
    }
    if !has_user_agent {
        headers.insert(HeaderName::from_static("user-agent"), HeaderValue::from_static(BUN_USER_AGENT));
        orig_headers.insert("User-Agent");
    }
    if !has_accept {
        headers.insert(HeaderName::from_static("accept"), HeaderValue::from_static(DEFAULT_ACCEPT));
        orig_headers.insert("Accept");
    }
    if !has_host {
        orig_headers.insert("Host");
    }
    if !has_accept_encoding {
        headers.insert(HeaderName::from_static("accept-encoding"), HeaderValue::from_static(DEFAULT_ACCEPT_ENCODING));
        orig_headers.insert("Accept-Encoding");
    }
    if has_body && !has_content_length {
        orig_headers.insert("Content-Length");
    }

    Ok((headers, orig_headers))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Debug)]
    struct ParsedClientHello {
        ciphers: Vec<u16>,
        extensions: Vec<u16>,
        supported_groups: Vec<u16>,
        signature_algorithms: Vec<u16>,
        alpn_protocols: Vec<String>,
        supported_versions: Vec<u16>,
    }

    impl Headers {
        pub(crate) fn contains(&self, name: &str) -> bool {
            self.indices.contains_key(&name.to_ascii_lowercase())
        }

        pub(crate) fn get(&self, name: &str) -> Option<&str> {
            let &idx = self.indices.get(&name.to_ascii_lowercase())?;
            self.fields.get(idx).map(|(_, value)| value.as_str())
        }

        pub(crate) fn len(&self) -> usize {
            self.fields.len()
        }
    }

    impl<T: Transport + 'static> From<Arc<T>> for HttpTransport {
        fn from(transport: Arc<T>) -> Self {
            Self { inner: transport }
        }
    }

    fn is_grease(val: u16) -> bool {
        (val & 0x0f0f) == 0x0a0a && (val >> 8) == (val & 0xff)
    }

    fn read_u16(buf: &[u8], pos: &mut usize) -> u16 {
        let v = u16::from_be_bytes([buf[*pos], buf[*pos + 1]]);
        *pos += 2;
        v
    }

    fn parse_client_hello(record: &[u8]) -> ParsedClientHello {
        assert_eq!(record[0], 0x16, "expected TLS Handshake record");
        let rec_len = u16::from_be_bytes([record[3], record[4]]) as usize;
        let hs = &record[5..5 + rec_len];

        assert_eq!(hs[0], 0x01, "expected ClientHello handshake");
        let mut pos = 4;
        pos += 2 + 32;

        let sid_len = hs[pos] as usize;
        pos += 1 + sid_len;

        let cs_len = read_u16(hs, &mut pos) as usize;
        let mut ciphers = Vec::with_capacity(cs_len / 2);
        for _ in 0..(cs_len / 2) {
            ciphers.push(read_u16(hs, &mut pos));
        }

        let comp_len = hs[pos] as usize;
        pos += 1 + comp_len;

        let ext_total_len = read_u16(hs, &mut pos) as usize;
        let ext_end = pos + ext_total_len;

        let mut extensions = Vec::new();
        let mut supported_groups = Vec::new();
        let mut signature_algorithms = Vec::new();
        let mut alpn_protocols = Vec::new();
        let mut supported_versions = Vec::new();

        while pos < ext_end {
            let ext_type = read_u16(hs, &mut pos);
            let ext_len = read_u16(hs, &mut pos) as usize;
            let ext_data = &hs[pos..pos + ext_len];
            pos += ext_len;

            extensions.push(ext_type);

            match ext_type {
                10 => {
                    let mut p = 0;
                    let list_len = read_u16(ext_data, &mut p) as usize;
                    for _ in 0..(list_len / 2) {
                        supported_groups.push(read_u16(ext_data, &mut p));
                    }
                }
                13 => {
                    let mut p = 0;
                    let list_len = read_u16(ext_data, &mut p) as usize;
                    for _ in 0..(list_len / 2) {
                        signature_algorithms.push(read_u16(ext_data, &mut p));
                    }
                }
                16 => {
                    let mut p = 0;
                    let list_len = read_u16(ext_data, &mut p) as usize;
                    let end = p + list_len;
                    while p < end {
                        let proto_len = ext_data[p] as usize;
                        p += 1;
                        alpn_protocols.push(String::from_utf8_lossy(&ext_data[p..p + proto_len]).into_owned());
                        p += proto_len;
                    }
                }
                43 => {
                    let list_len = ext_data[0] as usize;
                    let mut p = 1;
                    for _ in 0..(list_len / 2) {
                        supported_versions.push(read_u16(ext_data, &mut p));
                    }
                }
                _ => {}
            }
        }

        ParsedClientHello {
            ciphers,
            extensions,
            supported_groups,
            signature_algorithms,
            alpn_protocols,
            supported_versions,
        }
    }

    #[tokio::test]
    async fn test_tls_client_hello_matches_bun_1_4_4() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let capture_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            buf.truncate(n);
            buf
        });

        let _transport = HttpTransport::new().unwrap();
        let test_client = new_client_builder().no_proxy().resolve("bun-test.qoder.local", addr).build().unwrap();
        let _ = test_client.get(format!("https://bun-test.qoder.local:{}/probe", addr.port())).send().await;

        let raw_client_hello = capture_task.await.unwrap();
        let parsed = parse_client_hello(&raw_client_hello);

        assert_eq!(parsed.alpn_protocols, vec!["http/1.1"]);
        assert_eq!(parsed.supported_versions, vec![0x0304, 0x0303]);
        assert!(!parsed.ciphers.iter().copied().any(is_grease));
        assert!(!parsed.supported_groups.iter().copied().any(is_grease));
        assert!(!parsed.extensions.iter().copied().any(is_grease));

        let expected_ciphers: Vec<u16> = vec![
            0x1301, 0x1302, 0x1303, 0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc009, 0xc013, 0xc00a, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035,
        ];
        assert_eq!(parsed.ciphers, expected_ciphers);

        let expected_groups: Vec<u16> = vec![0x11ec, 0x001d, 0x0017, 0x0018];
        assert_eq!(parsed.supported_groups, expected_groups);

        let expected_sigalgs: Vec<u16> = vec![0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601, 0x0807, 0x0603, 0x0201];
        assert_eq!(parsed.signature_algorithms, expected_sigalgs);

        let expected_extensions: Vec<u16> = vec![0, 23, 65281, 10, 11, 35, 16, 5, 13, 18, 51, 45, 43];
        assert_eq!(parsed.extensions, expected_extensions);
    }

    fn no_proxy_transport() -> WreqTransport {
        WreqTransport {
            client: new_client_builder().no_proxy().build().unwrap(),
        }
    }

    #[tokio::test]
    async fn test_http1_wire_header_case_and_order() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let capture_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            buf.truncate(n);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
            buf
        });

        let transport = no_proxy_transport();
        let mut req = Request::post(format!("http://{addr}/algo/api/v2/test"))
            .header("X-Request-ID", "req-001")
            .header("Cosy-MachineOS", "darwin")
            .header("Cosy-ClientType", "cli")
            .header("Cosy-MachineId", "machine-123")
            .header("Content-Type", "application/json");
        req.body = Some(Bytes::from_static(br#"{"ping":true}"#));

        let resp = transport.send(req).await.unwrap();
        assert_eq!(resp.status, 200);
        assert!(resp.is_success());
        assert_eq!(resp.text().await.unwrap(), "ok");

        let raw = String::from_utf8(capture_task.await.unwrap()).unwrap();
        let (head, raw_body) = raw.split_once("\r\n\r\n").expect("valid HTTP/1.1 framing");
        assert_eq!(raw_body, r#"{"ping":true}"#);

        let mut lines = head.split("\r\n");
        assert_eq!(lines.next().unwrap(), "POST /algo/api/v2/test HTTP/1.1");

        let wire_headers: Vec<(&str, &str)> = lines.map(|line| line.split_once(": ").expect("header line")).collect();
        let wire_names: Vec<&str> = wire_headers.iter().map(|(k, _)| *k).collect();

        assert_eq!(
            wire_names,
            vec![
                "Content-Type",
                "Cosy-ClientType",
                "Cosy-MachineId",
                "Cosy-MachineOS",
                "X-Request-ID",
                "Connection",
                "User-Agent",
                "Accept",
                "Host",
                "Accept-Encoding",
                "Content-Length",
            ]
        );
    }

    #[tokio::test]
    async fn test_http1_explicit_headers_deduplicate_case_insensitively() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let capture_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            buf.truncate(n);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
            buf
        });

        let transport = no_proxy_transport();
        let mut req = Request::post(format!("http://{addr}/test"))
            .header("content-type", "application/json")
            .header("Content-Type", "application/json; charset=utf-8")
            .header("Accept", "text/event-stream")
            .header("Accept-Encoding", "identity");
        req.body = Some(Bytes::from_static(br#"{"a":1}"#));

        let resp = transport.send(req).await.unwrap();
        assert_eq!(resp.status, 200);

        let raw = String::from_utf8(capture_task.await.unwrap()).unwrap();
        let (head, _) = raw.split_once("\r\n\r\n").unwrap();
        let wire_headers: Vec<(&str, &str)> = head.split("\r\n").skip(1).map(|line| line.split_once(": ").unwrap()).collect();
        let ct_count = wire_headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-type")).count();
        assert_eq!(ct_count, 1);
        assert!(wire_headers.contains(&("Content-Type", "application/json; charset=utf-8")));
    }

    #[tokio::test]
    async fn test_send_returns_raw_status_and_body_on_non_2xx() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = r#"{"error":"invalid_grant"}"#;
            let resp = format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let transport = no_proxy_transport();
        let req = Request::get(format!("http://{addr}/fail"));
        let resp = transport.send(req).await.unwrap();
        assert_eq!(resp.status, 401);
        assert!(!resp.is_success());
        assert_eq!(resp.text().await.unwrap(), r#"{"error":"invalid_grant"}"#);

        server.await.unwrap();
    }
}
