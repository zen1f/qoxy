//! [`Session`] PKCE 设备授权登录与账号属性补全

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use qoxy_provider::{AccountRegion, LoginSession, ProviderError};
use rand::Rng as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::time::Instant;
use uuid::Uuid;

use super::credentials::Credentials;
use super::session::Session;
use super::token::{DeviceToken, DeviceTokenPayload};
use crate::client::{CosyRequest, OpenApiRequest};
use crate::device::Device;
use crate::endpoint::{Endpoint, Topology};
use crate::{Error, Region, b64};

const CLI_CLIENT_ID: &str = "e883ade2-e6e3-4d6d-adf7-f92ceff5fdcb";
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

struct Pkce {
    nonce: String,
    verifier: String,
    challenge: String,
}

/// 单次 Qoder CLI PKCE 登录会话
pub(super) struct QoderLoginSession {
    pkce: Pkce,
    region: Region,
    session: Session,
    authorize_url: String,
}

#[derive(Deserialize)]
struct PollDeviceTokenReply {
    uid: Option<String>,
    #[serde(flatten)]
    token: DeviceTokenPayload,
    user_id: Option<String>,
    #[serde(rename = "userId")]
    user_id_camel: Option<String>,
}

#[derive(Deserialize)]
struct Organization {
    id: Option<String>,
    org_id: Option<String>,
    #[serde(rename = "orgId")]
    org_id_camel: Option<String>,
}

#[derive(Deserialize)]
struct GetUserProfileReply {
    id: Option<String>,
    uid: Option<String>,
    user_id: Option<String>,

    #[serde(rename = "orgId")]
    org_id: Option<String>,
    organization: Option<Organization>,
    organization_id: Option<String>,
    organization_tags: Option<Vec<String>>,
    #[serde(rename = "organizationId")]
    organization_id_camel: Option<String>,
    #[serde(rename = "organizationTags")]
    organization_tags_camel: Option<Vec<String>>,

    data_policy_agreed: Option<bool>,
    #[serde(rename = "dataPolicyAgreed")]
    data_policy_agreed_camel: Option<bool>,
}

#[derive(Deserialize)]
struct GetOrgTagsReply {
    tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct DataPolicy {
    agreed: Option<bool>,
}

#[derive(Deserialize)]
struct GetDataPolicyReply {
    data: Option<DataPolicy>,
}

impl Session {
    pub(super) fn start_login(&self, region: Region) -> QoderLoginSession {
        let pkce = Pkce::generate();
        let authorize_url = pkce.authorize_url(region, &self.device);
        QoderLoginSession {
            pkce,
            region,
            authorize_url,
            session: self.shallow_clone(),
        }
    }

    async fn poll_device_authorization_until(&self, openapi: &Endpoint, pkce: &Pkce, deadline: Instant) -> Result<(DeviceToken, Option<String>, usize), Error> {
        let path = pkce.poll_path();
        let mut attempts = 0usize;

        loop {
            if Instant::now() >= deadline {
                return Err(Error::LoginTimeout { attempts });
            }

            attempts += 1;
            let req = OpenApiRequest::get(openapi.clone(), &path).build().authorize(&self.device, None);
            let Ok(poll_result) = tokio::time::timeout_at(deadline, self.poll_once(req)).await else {
                return Err(Error::LoginTimeout { attempts });
            };

            match poll_result {
                Ok(Some((token, uid))) => return Ok((token, uid, attempts)),
                Ok(None) => {}
                Err(err) => return Err(err),
            }

            if tokio::time::timeout_at(deadline, tokio::time::sleep(DEFAULT_POLL_INTERVAL)).await.is_err() {
                return Err(Error::LoginTimeout { attempts });
            }
        }
    }

    async fn poll_once(&self, req: crate::transport::Request) -> Result<Option<(DeviceToken, Option<String>)>, Error> {
        match self.transport.send(req).await?.json::<PollDeviceTokenReply>().await {
            Ok(reply) => {
                let uid = reply.uid().map(str::to_string);
                Ok(reply.into_device_token(crate::now_unix_secs()).map(|token| (token, uid)))
            }
            Err(Error::HttpStatus { status: 404, .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn finalize_login(&self, region: Region, topology: &Topology, token: &DeviceToken, fallback_uid: Option<&str>) -> Result<Credentials, Error> {
        let mut creds = self.fetch_credentials(&topology.openapi, region, token, fallback_uid).await?;

        if !creds.uid().is_empty() {
            match self.fetch_data_policy(&topology.center, &creds).await {
                Ok(Some(agreed)) if agreed != creds.data_policy_agreed() => {
                    creds = creds.with_data_policy_agreed(agreed)?;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(error = %err, "GET /algo/api/v2/config/getDataPolicy failed"),
            }

            if let Err(err) = self.fetch_user_status(&topology.openapi, &creds).await {
                tracing::warn!(error = %err, "GET /api/v3/user/status failed");
            }
        }

        self.store.save(&creds).await?;
        *self.credentials.lock().await = Some(Arc::new(creds.clone()));
        self.locally_expired.store(false, Ordering::Release);
        Ok(creds)
    }

    async fn fetch_credentials(&self, openapi: &Endpoint, region: Region, token: &DeviceToken, fallback_uid: Option<&str>) -> Result<Credentials, Error> {
        let req = OpenApiRequest::get(openapi.clone(), "/api/v1/userinfo").build().authorize(&self.device, Some(token.token()));
        let raw = self.transport.send(req).await?.text_if_success().await?;
        let reply: GetUserProfileReply = serde_json::from_str(&b64::decode_or_passthrough(&raw)).map_err(Error::Deserialize)?;

        let uid = reply.uid(fallback_uid).unwrap_or_default().to_string();
        let organization_id = reply.organization_id().map(str::to_string);
        let mut organization_tags = reply.organization_tags();
        let data_policy_agreed = reply.data_policy_agreed();

        if let Some(org_id) = organization_id.as_deref()
            && organization_tags.is_empty()
        {
            match self.fetch_org_tags(openapi, token, org_id).await {
                Ok(tags) => organization_tags = tags,
                Err(err) => tracing::warn!(error = %err, org_id, "GET /organizations/{{orgId}}/tags failed"),
            }
        }

        Credentials::new(region, token, uid, organization_id, organization_tags, data_policy_agreed)
    }

    async fn fetch_org_tags(&self, openapi: &Endpoint, token: &DeviceToken, org_id: &str) -> Result<Vec<String>, Error> {
        let path = format!("/api/v1/organizations/{}/tags", encode_path_segment(org_id));
        let req = OpenApiRequest::get(openapi.clone(), &path).build().authorize(&self.device, Some(token.token()));
        let reply = self.transport.send(req).await?.json::<GetOrgTagsReply>().await?;
        Ok(reply.tags.unwrap_or_default())
    }

    async fn fetch_data_policy(&self, center: &Endpoint, creds: &Credentials) -> Result<Option<bool>, Error> {
        let path = format!("/algo/api/v2/config/getDataPolicy?requestId={}&version=2", Uuid::new_v4());
        let req = CosyRequest::get(center.clone(), &path).accept_json().build().sign(&self.device, creds);
        let reply = self.transport.send(req).await?.json::<GetDataPolicyReply>().await?;
        Ok(reply.data.and_then(|policy| policy.agreed))
    }

    async fn fetch_user_status(&self, openapi: &Endpoint, creds: &Credentials) -> Result<(), Error> {
        let req = OpenApiRequest::get(openapi.clone(), "/api/v3/user/status").build().authorize(&self.device, Some(creds.device_token()));
        self.transport.send(req).await?.ensure_success().await
    }
}

impl QoderLoginSession {
    async fn complete_within(self, timeout: Duration) -> Result<Credentials, Error> {
        let deadline = Instant::now() + timeout;
        let topology = Topology::new(self.region);
        let (token, fallback_uid, attempts) = self.session.poll_device_authorization_until(&topology.openapi, &self.pkce, deadline).await?;
        tokio::time::timeout_at(deadline, self.session.finalize_login(self.region, &topology, &token, fallback_uid.as_deref()))
            .await
            .unwrap_or_else(|_| Err(Error::LoginTimeout { attempts }))
    }
}

#[async_trait]
impl LoginSession for QoderLoginSession {
    fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    async fn wait(self: Box<Self>) -> Result<AccountRegion, ProviderError> {
        self.wait_timeout(DEFAULT_LOGIN_TIMEOUT).await
    }

    async fn wait_timeout(self: Box<Self>, timeout: Duration) -> Result<AccountRegion, ProviderError> {
        let creds = self.complete_within(timeout).await.map_err(ProviderError::from)?;
        Ok(creds.region())
    }
}

impl Pkce {
    fn generate() -> Self {
        let mut entropy = [0u8; 32];
        rand::rng().fill_bytes(&mut entropy);
        let verifier = URL_SAFE_NO_PAD.encode(entropy);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let nonce = Uuid::new_v4().to_string();
        Self { nonce, verifier, challenge }
    }

    fn authorize_url(&self, region: Region, device: &Device) -> String {
        let base_url = match region {
            Region::Intl => "https://qoder.com/device/selectAccounts",
            Region::Cn => "https://qoder.cn/device/selectAccounts",
        };
        format!(
            "{base_url}?sourceType=CLI&challenge={}&challenge_method=S256&nonce={}&machine_id={}&client_id={CLI_CLIENT_ID}",
            self.challenge,
            self.nonce,
            device.id()
        )
    }

    fn poll_path(&self) -> String {
        format!("/api/v1/deviceToken/poll?nonce={}&verifier={}&challenge_method=S256", self.nonce, self.verifier)
    }
}

impl PollDeviceTokenReply {
    fn uid(&self) -> Option<&str> {
        [self.user_id.as_deref(), self.user_id_camel.as_deref(), self.uid.as_deref()].into_iter().flatten().find(|s| !s.is_empty())
    }

    fn into_device_token(self, now_unix: i64) -> Option<DeviceToken> {
        self.token.into_token(now_unix)
    }
}

impl GetUserProfileReply {
    fn uid<'a>(&'a self, fallback: Option<&'a str>) -> Option<&'a str> {
        [self.id.as_deref(), self.user_id.as_deref(), self.uid.as_deref(), fallback].into_iter().flatten().find(|s| !s.is_empty())
    }

    fn organization_id(&self) -> Option<&str> {
        [
            self.org_id.as_deref(),
            self.organization_id.as_deref(),
            self.organization_id_camel.as_deref(),
            self.organization.as_ref().and_then(Organization::id),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
    }

    fn organization_tags(&self) -> Vec<String> {
        [&self.organization_tags, &self.organization_tags_camel]
            .into_iter()
            .flatten()
            .map(|list| list.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>())
            .find(|list| !list.is_empty())
            .unwrap_or_default()
    }

    fn data_policy_agreed(&self) -> bool {
        self.data_policy_agreed.or(self.data_policy_agreed_camel).unwrap_or(true)
    }
}

impl Organization {
    fn id(&self) -> Option<&str> {
        [self.org_id.as_deref(), self.org_id_camel.as_deref(), self.id.as_deref()].into_iter().flatten().find(|s| !s.is_empty())
    }
}

fn encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::AtomicUsize;

    use bytes::Bytes;

    use super::*;
    use crate::auth::CredentialStore;
    use crate::transport::{HttpTransport, Request, Response, Transport};

    struct MemoryStore(StdMutex<Option<Credentials>>);

    #[async_trait]
    impl CredentialStore for MemoryStore {
        async fn load(&self) -> Result<Option<Credentials>, Error> {
            Ok(self.0.lock().unwrap().clone())
        }

        async fn save(&self, creds: &Credentials) -> Result<(), Error> {
            *self.0.lock().unwrap() = Some(creds.clone());
            Ok(())
        }

        async fn remove(&self) -> Result<bool, Error> {
            Ok(self.0.lock().unwrap().take().is_some())
        }
    }

    struct FnTransport<F>(F);

    #[async_trait]
    impl<F> Transport for FnTransport<F>
    where
        F: Fn(Request) -> Result<Response, Error> + Send + Sync,
    {
        async fn send(&self, req: Request) -> Result<Response, Error> {
            (self.0)(req)
        }
    }

    fn mock_response(status: u16, body: impl Into<Bytes>) -> Response {
        let bytes = body.into();
        Response::from_stream(status, Box::pin(futures_util::stream::once(async move { Ok(bytes) })))
    }

    fn mock_transport<F>(f: F) -> HttpTransport
    where
        F: Fn(Request) -> Result<Response, Error> + Send + Sync + 'static,
    {
        HttpTransport::from(Arc::new(FnTransport(f)))
    }

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-login-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    #[test]
    fn test_pkce_generates_rfc7636_challenge_and_region_urls() {
        let pkce = Pkce::generate();
        assert_eq!(pkce.verifier.len(), 43);
        assert!(pkce.verifier.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.verifier.as_bytes()));
        assert_eq!(pkce.challenge, expected);
        assert!(Uuid::parse_str(&pkce.nonce).is_ok());

        let device = test_device();
        let intl_url = pkce.authorize_url(Region::Intl, &device);
        assert!(intl_url.starts_with("https://qoder.com/device/selectAccounts?sourceType=CLI&challenge="));
        assert!(intl_url.contains(&format!("machine_id={}", device.id())));

        let cn_url = pkce.authorize_url(Region::Cn, &device);
        assert!(cn_url.starts_with("https://qoder.cn/device/selectAccounts?sourceType=CLI&challenge="));

        assert_eq!(pkce.poll_path(), format!("/api/v1/deviceToken/poll?nonce={}&verifier={}&challenge_method=S256", pkce.nonce, pkce.verifier));
    }

    #[tokio::test(start_paused = true)]
    async fn test_login_waits_through_404_and_empty_200_and_degrades_optional_steps() {
        let poll_attempts = Arc::new(AtomicUsize::new(0));
        let pa = Arc::clone(&poll_attempts);

        let transport = mock_transport(move |req: Request| {
            if req.url.contains("/api/v1/deviceToken/poll?") {
                return match pa.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(mock_response(404, r#"{"errorCode":"NotFound"}"#)),
                    1 => Ok(mock_response(200, "{}")),
                    _ => Ok(mock_response(200, r#"{"token":"dt-ok","refresh_token":"rt-ok","user_id":"uid-fallback"}"#)),
                };
            }
            if req.url.ends_with("/api/v1/userinfo") {
                return Ok(mock_response(200, b64::encode(br#"{"orgId":"org/special","dataPolicyAgreed":true}"#)));
            }
            if req.url.ends_with("/api/v1/organizations/org%2Fspecial/tags") {
                return Ok(mock_response(500, "tags down"));
            }
            if req.url.contains("/algo/api/v2/config/getDataPolicy?") {
                return Ok(mock_response(503, "policy down"));
            }
            if req.url.ends_with("/api/v3/user/status") {
                return Ok(mock_response(502, "status down"));
            }
            Ok(mock_response(404, "{}"))
        });

        let session = Session::new(transport, test_device(), Arc::new(MemoryStore(StdMutex::new(None))));
        let creds = session.start_login(Region::Intl).complete_within(DEFAULT_LOGIN_TIMEOUT).await.expect("optional step failures must not abort login");

        assert_eq!(poll_attempts.load(Ordering::SeqCst), 3);
        assert_eq!(creds.uid(), "uid-fallback");
        assert_eq!(creds.organization_id(), Some("org/special"));
        assert!(creds.organization_tags().is_empty());
        assert!(creds.data_policy_agreed());
    }

    #[tokio::test(start_paused = true)]
    async fn test_login_aborts_immediately_on_500_poll_error() {
        let poll_attempts = Arc::new(AtomicUsize::new(0));
        let pa = Arc::clone(&poll_attempts);
        let transport = mock_transport(move |_req: Request| {
            pa.fetch_add(1, Ordering::SeqCst);
            Ok(mock_response(500, "internal error"))
        });

        let session = Session::new(transport, test_device(), Arc::new(MemoryStore(StdMutex::new(None))));
        let err = session.start_login(Region::Cn).complete_within(DEFAULT_LOGIN_TIMEOUT).await.unwrap_err();
        assert!(matches!(err, Error::HttpStatus { status: 500, .. }));
        assert_eq!(poll_attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn test_login_timeout_after_default_max_attempts() {
        let transport = mock_transport(|_req: Request| Ok(mock_response(404, "{}")));
        let session = Session::new(transport, test_device(), Arc::new(MemoryStore(StdMutex::new(None))));

        let err = session.start_login(Region::Cn).complete_within(DEFAULT_LOGIN_TIMEOUT).await.unwrap_err();
        assert!(matches!(err, Error::LoginTimeout { attempts: 300 }));
    }
}
