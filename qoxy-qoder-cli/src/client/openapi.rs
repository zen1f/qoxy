//! Qoder OpenAPI 通道协议：[`OpenApiRequest`] 与 [`OpenApiRequestBuilder`]

use bytes::Bytes;
use serde::Serialize;
use uuid::Uuid;

use super::AuthenticatedRequest;
use crate::auth::Credentials;
use crate::device::Device;
use crate::endpoint::Endpoint;
use crate::transport::{Headers, Method, Request};
use crate::{CLI_VERSION, CLIENT_TYPE, Error};

/// OpenAPI 通道请求对象（由 [`OpenApiRequestBuilder`] 构造，支持交由 [`crate::Client::send`] 或直接编码发送）
pub(crate) struct OpenApiRequest {
    body: Option<Bytes>,
    path: String,
    method: Method,
    headers: Headers,
    endpoint: Endpoint,
}

/// [`OpenApiRequest`] 构建器
pub(crate) struct OpenApiRequestBuilder {
    body: Option<Bytes>,
    path: String,
    method: Method,
    headers: Headers,
    endpoint: Endpoint,
}

impl OpenApiRequest {
    /// 开始构造 OpenAPI GET 请求
    pub(crate) fn get(endpoint: Endpoint, path: impl Into<String>) -> OpenApiRequestBuilder {
        OpenApiRequestBuilder::new(Method::Get, endpoint, path)
    }

    /// 开始构造 OpenAPI POST 请求
    pub(crate) fn post(endpoint: Endpoint, path: impl Into<String>) -> OpenApiRequestBuilder {
        OpenApiRequestBuilder::new(Method::Post, endpoint, path)
    }

    /// 附加 OpenAPI 通道协议头与可选 Bearer 认证，生成最终待发送的 HTTP 请求报文
    pub(crate) fn authorize(&self, device: &Device, bearer_token: Option<&str>) -> Request {
        let url = self.endpoint.join(&self.path);
        let mut req = match self.method {
            Method::Get => Request::get(url),
            Method::Post => Request::post(url),
        };
        req.body.clone_from(&self.body);
        req.headers.clone_from(&self.headers);

        req.headers.insert("Cosy-ClientType".to_string(), CLIENT_TYPE.to_string());
        req.headers.insert("Cosy-MachineOS".to_string(), device.os().to_string());
        req.headers.insert("Cosy-Version".to_string(), CLI_VERSION.to_string());
        req.headers.insert("X-Request-ID".to_string(), Uuid::new_v4().to_string().to_uppercase());

        let region_header = self.endpoint.region_header();
        if !region_header.is_empty() {
            req.headers.insert("X-Qoder-Region".to_string(), region_header.to_string());
        }

        if req.method == Method::Post {
            req.headers.insert_if_absent(String::from("Content-Type"), String::from("application/json"));
        }

        if let Some(token) = bearer_token {
            req.headers.insert("Authorization".to_string(), format!("Bearer {token}"));
        }

        req
    }
}

impl AuthenticatedRequest for OpenApiRequest {
    fn build_request(&self, device: &Device, creds: &Credentials) -> Result<Request, Error> {
        Ok(self.authorize(device, Some(creds.device_token())))
    }
}

impl OpenApiRequestBuilder {
    fn new(method: Method, endpoint: Endpoint, path: impl Into<String>) -> Self {
        Self {
            method,
            endpoint,
            path: path.into(),
            body: None,
            headers: Headers::new(),
        }
    }

    /// 序列化 JSON 请求体并设置 `Content-Type: application/json`
    pub(crate) fn json<B: Serialize>(mut self, body: &B) -> Result<Self, Error> {
        let raw = serde_json::to_vec(body).map_err(Error::Serialize)?;
        self.body = Some(Bytes::from(raw));
        self.headers.insert("Content-Type".to_string(), "application/json".to_string());
        Ok(self)
    }

    /// 完成构建并返回 [`OpenApiRequest`]
    pub(crate) fn build(self) -> OpenApiRequest {
        OpenApiRequest {
            method: self.method,
            endpoint: self.endpoint,
            path: self.path,
            body: self.body,
            headers: self.headers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Region;

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-openapi-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    #[test]
    fn test_authorize_attaches_openapi_headers_and_post_content_type() {
        let device = test_device();
        let ep = Endpoint::new("https://api.qoder.sh", Region::Intl, "2");

        let get_req = OpenApiRequest::get(ep.clone(), "/api/v1/userinfo").build().authorize(&device, Some("dt-1"));
        assert_eq!(get_req.headers.get("Cosy-ClientType"), Some(CLIENT_TYPE));
        assert_eq!(get_req.headers.get("Cosy-Version"), Some(CLI_VERSION));
        assert_eq!(get_req.headers.get("X-Qoder-Region"), Some("2"));
        assert_eq!(get_req.headers.get("Authorization"), Some("Bearer dt-1"));
        assert!(get_req.headers.contains("X-Request-ID"));
        assert!(!get_req.headers.contains("Content-Type"));

        let post_req = OpenApiRequest::post(ep, "/api/v1/deviceToken/delete").build().authorize(&device, None);
        assert_eq!(post_req.headers.get("Content-Type"), Some("application/json"));
        assert!(!post_req.headers.contains("Authorization"));
    }
}
