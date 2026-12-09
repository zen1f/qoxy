//! Qoder Cosy 通道协议：[`CosyRequest`]、[`CosyRequestBuilder`] 与内部 `Bearer COSY` MD5 签名

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use md5::{Digest, Md5};
use serde::Serialize;
use uuid::Uuid;

use super::AuthenticatedRequest;
use crate::auth::Credentials;
use crate::device::Device;
use crate::endpoint::Endpoint;
use crate::transport::{Headers, Method, Request};
use crate::{CLI_VERSION, CLIENT_TYPE, Error, b64};

const BUSINESS_PRODUCT: &str = "cli";
const BUSINESS_TYPE: &str = "agent";
const SCENE: &str = "assistant";
const LOGIN_VERSION: &str = "v2";

/// Cosy 通道鉴权请求对象（由 [`CosyRequestBuilder`] 构造，交由 [`crate::Client::send`] 自动获取/刷新凭证并重签发送）
pub(crate) struct CosyRequest {
    body: Option<Bytes>,
    path: String,
    method: Method,
    headers: Headers,
    endpoint: Endpoint,

    accept_json: bool,
    include_hostname: bool,
}

/// [`CosyRequest`] 构建器
pub(crate) struct CosyRequestBuilder {
    body: Option<Bytes>,
    path: String,
    method: Method,
    headers: Headers,
    endpoint: Endpoint,

    accept_json: bool,
    include_hostname: bool,
}

#[derive(Serialize)]
struct CosySignPayload<'a> {
    version: &'static str,
    #[serde(rename = "requestId")]
    request_id: &'a str,
    info: &'a str,
    #[serde(rename = "cosyVersion")]
    cosy_version: &'static str,
    #[serde(rename = "ideVersion")]
    ide_version: &'static str,
}

impl CosyRequest {
    /// 开始构造 Cosy GET 请求
    pub(crate) fn get(endpoint: Endpoint, path: impl Into<String>) -> CosyRequestBuilder {
        CosyRequestBuilder::new(Method::Get, endpoint, path)
    }

    /// 开始构造 Cosy POST 请求
    pub(crate) fn post(endpoint: Endpoint, path: impl Into<String>) -> CosyRequestBuilder {
        CosyRequestBuilder::new(Method::Post, endpoint, path)
    }

    /// 结合设备画像与凭证编码并签名，生成最终待发送的 HTTP 请求报文
    pub(crate) fn sign(&self, device: &Device, creds: &Credentials) -> Request {
        let url = self.endpoint.join(&self.path);
        let mut req = match self.method {
            Method::Get => Request::get(url),
            Method::Post => Request::post(url),
        };
        req.body.clone_from(&self.body);
        req.headers.clone_from(&self.headers);
        if self.include_hostname {
            req = req.header_if_non_empty("Cosy-MachineHostname", device.hostname());
        }
        if self.accept_json {
            self.apply_json_headers(&mut req, device);
        }
        self.apply_signature(&mut req, device, creds);
        req
    }

    /// 附加 Cosy JSON 通道头（`Content-Type` / `Accept` / `Accept-Encoding: identity` / `Cosy-ClientIp`）
    fn apply_json_headers(&self, req: &mut Request, device: &Device) {
        req.headers.insert("Content-Type".to_string(), "application/json".to_string());
        req.headers.insert("Accept".to_string(), "application/json".to_string());
        req.headers.insert("Accept-Encoding".to_string(), "identity".to_string());
        req.headers.insert("Cosy-ClientIp".to_string(), device.id().to_string());
    }

    /// 对 Cosy 请求执行可选 POST 混淆编码（`?Encode=1` + `b64`），并附加 `X-Qoder-Region` 与 `Bearer COSY` 签名头
    fn apply_signature(&self, req: &mut Request, device: &Device, creds: &Credentials) {
        let body_for_sign = if let Some(raw_body) = req.body.take() {
            req.url = append_encode_param(std::mem::take(&mut req.url));
            let encoded = b64::encode(&raw_body);
            let for_sign = String::from_utf8(encoded.clone()).unwrap_or_default();
            req.body = Some(Bytes::from(encoded));
            for_sign
        } else {
            String::new()
        };

        let region_header = self.endpoint.region_header();
        if !region_header.is_empty() {
            req.headers.insert("X-Qoder-Region".to_string(), region_header.to_string());
        }
        req.headers.extend(build_sign_headers(creds, device, &req.url, &body_for_sign));
    }
}

impl AuthenticatedRequest for CosyRequest {
    fn build_request(&self, device: &Device, creds: &Credentials) -> Result<Request, Error> {
        Ok(self.sign(device, creds))
    }
}

impl CosyRequestBuilder {
    fn new(method: Method, endpoint: Endpoint, path: impl Into<String>) -> Self {
        Self {
            method,
            endpoint,
            path: path.into(),
            body: None,
            headers: Headers::new(),
            accept_json: false,
            include_hostname: false,
        }
    }

    /// 附加自定义请求头
    pub(crate) fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    /// 序列化 JSON 请求体并设置 `Content-Type: application/json`
    pub(crate) fn json<B: Serialize>(mut self, body: &B) -> Result<Self, Error> {
        let raw = serde_json::to_vec(body).map_err(Error::Serialize)?;
        self.body = Some(Bytes::from(raw));
        self.headers.insert("Content-Type".to_string(), "application/json".to_string());
        Ok(self)
    }

    /// 启用 Cosy JSON 通道头（`Accept: application/json`、`Accept-Encoding: identity`、`Cosy-ClientIp`）
    pub(crate) const fn accept_json(mut self) -> Self {
        self.accept_json = true;
        self
    }

    /// 附加宿主机 `Cosy-MachineHostname` 请求头
    pub(crate) const fn with_hostname(mut self) -> Self {
        self.include_hostname = true;
        self
    }

    /// 完成构建并返回 [`CosyRequest`]
    pub(crate) fn build(self) -> CosyRequest {
        CosyRequest {
            method: self.method,
            endpoint: self.endpoint,
            path: self.path,
            body: self.body,
            headers: self.headers,
            accept_json: self.accept_json,
            include_hostname: self.include_hostname,
        }
    }
}

fn build_sign_headers(creds: &Credentials, device: &Device, full_url: &str, encoded_body: &str) -> Headers {
    let cosy_date = crate::now_unix_secs().to_string();
    let request_id = Uuid::new_v4().to_string();
    let payload = CosySignPayload {
        version: "v1",
        request_id: &request_id,
        info: creds.encrypted_user_info(),
        cosy_version: CLI_VERSION,
        ide_version: "",
    };
    let payload_json = serde_json::to_vec(&payload).unwrap_or_default();
    let payload_b64 = STANDARD.encode(payload_json);
    let sign_path = extract_sign_path(full_url);

    let sig_input = format!("{payload_b64}\n{}\n{cosy_date}\n{encoded_body}\n{sign_path}", creds.cosy_key());
    let sig = md5_hex(sig_input.as_bytes());

    let mut headers = Headers::new();
    headers.insert("Authorization".to_string(), format!("Bearer COSY.{payload_b64}.{sig}"));
    headers.insert("Cosy-User".to_string(), creds.uid().to_string());
    headers.insert("Cosy-Key".to_string(), creds.cosy_key().to_string());
    headers.insert("Cosy-Date".to_string(), cosy_date);
    headers.insert("Cosy-Data-Policy".to_string(), if creds.data_policy_agreed() { "agree" } else { "disagree" }.to_string());
    headers.insert("Cosy-Version".to_string(), CLI_VERSION.to_string());
    headers.insert("Cosy-ClientType".to_string(), CLIENT_TYPE.to_string());
    headers.insert("Cosy-Business-Product".to_string(), BUSINESS_PRODUCT.to_string());
    headers.insert("Cosy-Business-Type".to_string(), BUSINESS_TYPE.to_string());
    headers.insert("Cosy-Scene".to_string(), SCENE.to_string());
    headers.insert("Cosy-MachineId".to_string(), device.id().to_string());
    headers.insert("Cosy-MachineOS".to_string(), device.os().to_string());
    headers.insert("Login-Version".to_string(), LOGIN_VERSION.to_string());

    // 无 UMID 原生降级（CLI WASM 默认行为，不发送 Cosy-MachineCode）
    headers.insert("Cosy-MachineToken".to_string(), device.id().to_string());
    headers.insert("Cosy-MachineType".to_string(), CLIENT_TYPE.to_string());

    if let Some(org_id) = creds.organization_id() {
        headers.insert("Cosy-Organization-Id".to_string(), org_id.to_string());
    }
    if !creds.organization_tags().is_empty() {
        headers.insert("Cosy-Organization-Tags".to_string(), creds.organization_tags().join(","));
    }

    headers
}

// 提取待签名路径：去除 scheme/host、截断 `?query` 并剥离前导 `/search` 或 `/algo`
fn extract_sign_path(url_or_path: &str) -> String {
    let without_scheme = url_or_path.split_once("://").map_or(url_or_path, |(_, rest)| rest.find('/').map_or("/", |idx| &rest[idx..]));

    let path = without_scheme.split_once('?').map_or(without_scheme, |(p, _)| p);

    path.strip_prefix("/search").or_else(|| path.strip_prefix("/algo")).unwrap_or(path).to_string()
}

fn append_encode_param(url: String) -> String {
    let Some((_, query)) = url.split_once('?') else {
        return format!("{url}?Encode=1");
    };

    if query.split('&').any(|pair| pair == "Encode=1" || pair.starts_with("Encode=")) {
        return url;
    }

    format!("{url}&Encode=1")
}

fn md5_hex(input: &[u8]) -> String {
    use std::fmt::Write as _;

    let digest = Md5::digest(input);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Region;

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-cosy-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    fn test_creds() -> Credentials {
        serde_json::from_str(
            r#"{
                "region": "intl",
                "device_token": "dt-1",
                "refresh_token": "rt-1",
                "uid": "uid-1",
                "data_policy_agreed": true
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn test_extract_sign_path() {
        assert_eq!(extract_sign_path("https://api.qoder.sh/algo/api/v2/config/getDataPolicy?requestId=1&version=2"), "/api/v2/config/getDataPolicy");
        assert_eq!(extract_sign_path("https://api.qoder.sh/search/api/v1/foo?x=1"), "/api/v1/foo");
        assert_eq!(extract_sign_path("/algo/api/v2/model/list"), "/api/v2/model/list");
        assert_eq!(extract_sign_path("/api/v1/plain?a=b"), "/api/v1/plain");
    }

    #[test]
    fn test_sign_json_get_builds_cosy_headers_and_signature() {
        let device = test_device();
        let creds = test_creds();
        let ep = Endpoint::new("https://api.qoder.sh", Region::Intl, "2");

        let req = CosyRequest::get(ep, "/algo/api/v2/config/getDataPolicy?requestId=1&version=2").accept_json().build().sign(&device, &creds);

        assert_eq!(req.headers.get("Cosy-Data-Policy"), Some("agree"));
        assert_eq!(req.headers.get("Cosy-MachineId"), Some(device.id()));
        assert_eq!(req.headers.get("Cosy-ClientIp"), Some(device.id()));
        assert_eq!(req.headers.get("Accept-Encoding"), Some("identity"));
        assert_eq!(req.headers.get("X-Qoder-Region"), Some("2"));
        assert!(!req.headers.contains("Cosy-Organization-Id"));
        assert!(!req.headers.contains("Cosy-Organization-Tags"));

        let auth = req.headers.get("Authorization").unwrap();
        let (payload_b64, sig) = auth.strip_prefix("Bearer COSY.").unwrap().split_once('.').unwrap();
        let cosy_date = req.headers.get("Cosy-Date").unwrap();
        let expected_sig = md5_hex(format!("{payload_b64}\n{}\n{cosy_date}\n\n/api/v2/config/getDataPolicy", creds.cosy_key()).as_bytes());
        assert_eq!(sig, expected_sig);
    }

    #[test]
    fn test_sign_post_encodes_body_appends_encode_param_and_signs() {
        let device = test_device();
        let creds = test_creds();
        let payload = serde_json::json!({"request_id": "r1", "stream": true});
        let raw_json = serde_json::to_vec(&payload).unwrap();

        let ep = Endpoint::new("https://global.qoder.com.cn", Region::Intl, "6");
        let req = CosyRequest::post(ep, "/algo/api/v2/service/pro/sse/agent_chat_generation?FetchKeys=llm_model_result&AgentId=agent_common")
            .json(&payload)
            .unwrap()
            .header("X-Model-Key", "fast")
            .build()
            .sign(&device, &creds);

        assert_eq!(
            req.url,
            "https://global.qoder.com.cn/algo/api/v2/service/pro/sse/agent_chat_generation?FetchKeys=llm_model_result&AgentId=agent_common&Encode=1"
        );
        let body_bytes = req.body.expect("post must carry encoded body");
        assert_eq!(b64::decode(&body_bytes).unwrap(), raw_json);
        let encoded_str = std::str::from_utf8(&body_bytes).unwrap();

        assert_eq!(req.headers.get("X-Model-Key"), Some("fast"));
        assert_eq!(req.headers.get("X-Qoder-Region"), Some("6"));
        assert!(!req.headers.contains("Cosy-ClientIp"));
        assert!(!req.headers.contains("Accept-Encoding"));

        let auth = req.headers.get("Authorization").unwrap();
        let (payload_b64, sig) = auth.strip_prefix("Bearer COSY.").unwrap().split_once('.').unwrap();
        let cosy_date = req.headers.get("Cosy-Date").unwrap();
        let expected_sig =
            md5_hex(format!("{payload_b64}\n{}\n{cosy_date}\n{encoded_str}\n/api/v2/service/pro/sse/agent_chat_generation", creds.cosy_key()).as_bytes());
        assert_eq!(sig, expected_sig);
    }

    #[test]
    fn test_append_encode_param_is_idempotent() {
        assert_eq!(append_encode_param("https://a.test/path".to_string()), "https://a.test/path?Encode=1");
        assert_eq!(append_encode_param("https://a.test/path?k=v".to_string()), "https://a.test/path?k=v&Encode=1");
        assert_eq!(append_encode_param("https://a.test/path?Encode=1".to_string()), "https://a.test/path?Encode=1");
    }
}
