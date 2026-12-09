//! Qoder 上游网关端点拓扑解析器（[`EndpointResolver`]）
//!
//! 职责边界：
//! - 维护 4 通道生产默认路由表（`openapi` / `center` / `infer` / `fast_mode`）；
//! - 可选启用动态端点发现（`GET <center>/jarv/api/v1/endpoints/{enterprise,public}/encoded`）与 5 分钟 TTL 单飞缓存；
//! - 不承载 OAuth 浏览器登录页地址或业务模型选路判断。

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::RwLock;
use tokio::time::Instant;

use crate::auth::{Credentials, Session};
use crate::device::Device;
use crate::transport::{HttpTransport, Request};
use crate::{CLI_VERSION, CLIENT_TYPE, Error, Region, b64};

/// 动态端点拓扑刷新周期（5 分钟，对齐 CLI `Zm`）
const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ENTERPRISE_ENDPOINTS_PATH: &str = "/jarv/api/v1/endpoints/enterprise/encoded";
const PUBLIC_ENDPOINTS_PATH: &str = "/jarv/api/v1/endpoints/public/encoded";

const INTL_API_URL: &str = "https://api.qoder.sh";
const INTL_FAST_MODE_URL: &str = "https://global.qoder.com.cn";
const CN_GATEWAY_URL: &str = "https://gateway.qoder.com.cn";

/// 单个上游网关节点（基础 URL、所属区域与对应的 `X-Qoder-Region` 路由头）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    url: String,
    region: Region,
    region_header: Cow<'static, str>,
}

/// 单个区域对应的完整 4 通道端点拓扑
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Topology {
    pub(crate) infer: Endpoint,
    pub(crate) center: Endpoint,
    pub(crate) openapi: Endpoint,
    pub(crate) fast_mode: Endpoint,
}

#[derive(Debug, Clone)]
struct CachedTopology {
    topology: Topology,
    refreshed_at: Instant,
}

#[derive(Debug, Default)]
struct TopologyCache {
    cn: RwLock<Option<CachedTopology>>,
    intl: RwLock<Option<CachedTopology>>,
}

/// 上游端点解析器：按区域分锁单飞发现、5 分钟 TTL 自动刷新、失败保留旧拓扑或默认拓扑
pub struct EndpointResolver {
    device: Device,
    session: Arc<Session>,
    transport: HttpTransport,

    cache: TopologyCache,
    discovery_enabled: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RegionHeaderValue {
    Str(String),
    Int(i64),
}

#[derive(Deserialize)]
struct EndpointNode {
    url: Option<String>,
    region: Option<RegionHeaderValue>,
    #[serde(rename = "type")]
    node_type: Option<String>,
}

#[derive(Deserialize)]
struct TopologyPayload {
    #[serde(rename = "fastMode")]
    fast_mode: Option<Vec<EndpointNode>>,
    #[serde(rename = "inferNodes")]
    infer_nodes: Option<Vec<EndpointNode>>,
    #[serde(rename = "centerNodes")]
    center_nodes: Option<Vec<EndpointNode>>,
    #[serde(rename = "openapiNodes")]
    openapi_nodes: Option<Vec<EndpointNode>>,
}

#[derive(Deserialize)]
struct DiscoverEndpointsReply {
    #[serde(flatten)]
    top: TopologyPayload,
    data: Option<TopologyPayload>,
}

impl EndpointResolver {
    /// 基于共享 [`HttpTransport`]、[`Device`] 与 [`Session`] 构造端点解析器
    pub fn new(transport: HttpTransport, device: Device, session: Arc<Session>, discover_endpoints: bool) -> Self {
        Self {
            device,
            session,
            transport,
            discovery_enabled: discover_endpoints,
            cache: TopologyCache::default(),
        }
    }

    pub(crate) async fn openapi(&self) -> Result<Endpoint, Error> {
        Ok(self.resolve_for_session().await?.openapi)
    }

    pub(crate) async fn infer(&self) -> Result<Endpoint, Error> {
        Ok(self.resolve_for_session().await?.infer)
    }

    pub(crate) async fn fast_mode(&self) -> Result<Endpoint, Error> {
        Ok(self.resolve_for_session().await?.fast_mode)
    }

    async fn resolve_for_session(&self) -> Result<Topology, Error> {
        let creds = self.session.acquire().await?;
        Ok(self.resolve_topology(creds.region(), Some(&creds)).await)
    }

    async fn resolve_topology(&self, region: Region, creds: Option<&Credentials>) -> Topology {
        if !self.discovery_enabled {
            return Topology::new(region);
        }

        let slot = self.cache.slot(region);
        let now = Instant::now();
        if let Some(entry) = slot.read().await.as_ref()
            && now.saturating_duration_since(entry.refreshed_at) < REFRESH_INTERVAL
        {
            return entry.topology.clone();
        }

        let mut guard = slot.write().await;
        let now = Instant::now();
        if let Some(entry) = guard.as_ref()
            && now.saturating_duration_since(entry.refreshed_at) < REFRESH_INTERVAL
        {
            return entry.topology.clone();
        }

        let center = Topology::new(region).center;

        if let Some(creds) = creds.filter(|c| !c.device_token().is_empty() && !c.uid().is_empty()) {
            match self.fetch_topology(&center, ENTERPRISE_ENDPOINTS_PATH, Some(creds)).await {
                Ok(topology) => {
                    tracing::debug!(region = region.as_str(), source = "enterprise", "discovered dynamic endpoints");
                    *guard = Some(CachedTopology {
                        topology: topology.clone(),
                        refreshed_at: now,
                    });
                    return topology;
                }
                Err(err) => {
                    tracing::warn!(
                        region = region.as_str(),
                        error = %err,
                        "enterprise endpoint discovery failed; falling back to public endpoints"
                    );
                }
            }
        }

        let topology = match self.fetch_topology(&center, PUBLIC_ENDPOINTS_PATH, None).await {
            Ok(topology) => {
                tracing::debug!(region = region.as_str(), source = "public", "discovered dynamic endpoints");
                topology
            }
            Err(err) => {
                tracing::warn!(
                    region = region.as_str(),
                    error = %err,
                    "endpoint discovery failed; keeping existing topology"
                );
                guard.as_ref().map_or_else(|| Topology::new(region), |entry| entry.topology.clone())
            }
        };

        *guard = Some(CachedTopology {
            topology: topology.clone(),
            refreshed_at: now,
        });
        topology
    }

    async fn fetch_topology(&self, center: &Endpoint, path: &str, creds: Option<&Credentials>) -> Result<Topology, Error> {
        let mut req = Request::get(center.join(path))
            .header("Cosy-ClientType", CLIENT_TYPE)
            .header("Cosy-MachineOS", self.device.os())
            .header("Cosy-Version", CLI_VERSION)
            .header_if_non_empty("X-Qoder-Region", center.region_header());
        if let Some(creds) = creds {
            req = req.header("Authorization", format!("Bearer {}", creds.device_token())).header("x-gw-user-id", creds.uid());
        }

        let raw = self.transport.send(req).await?.text_if_success().await?;
        let decoded = b64::decode_or_passthrough(&raw);
        let parsed: DiscoverEndpointsReply = serde_json::from_str(&decoded).map_err(Error::Deserialize)?;
        parsed.into_topology(center.region())
    }
}

impl std::fmt::Debug for EndpointResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointResolver").field("discovery_enabled", &self.discovery_enabled).finish_non_exhaustive()
    }
}

impl TopologyCache {
    const fn slot(&self, region: Region) -> &RwLock<Option<CachedTopology>> {
        match region {
            Region::Intl => &self.intl,
            Region::Cn => &self.cn,
        }
    }
}

impl Topology {
    pub(crate) fn new(region: Region) -> Self {
        match region {
            Region::Intl => Self {
                openapi: Endpoint::new(INTL_API_URL, region, "2"),
                center: Endpoint::new(INTL_API_URL, region, "2"),
                infer: Endpoint::new(INTL_API_URL, region, "3"),
                fast_mode: Endpoint::new(INTL_FAST_MODE_URL, region, "6"),
            },
            Region::Cn => Self {
                openapi: Endpoint::new(CN_GATEWAY_URL, region, "1"),
                center: Endpoint::new(CN_GATEWAY_URL, region, "1"),
                infer: Endpoint::new(CN_GATEWAY_URL, region, "1"),
                fast_mode: Endpoint::new(CN_GATEWAY_URL, region, "1"),
            },
        }
    }
}

impl Endpoint {
    pub(crate) fn new(url: impl Into<String>, region: Region, region_header: impl Into<Cow<'static, str>>) -> Self {
        let raw = url.into();
        Self {
            region,
            url: raw.trim().trim_end_matches('/').to_string(),
            region_header: region_header.into(),
        }
    }

    pub(crate) const fn region(&self) -> Region {
        self.region
    }

    pub(crate) fn region_header(&self) -> &str {
        &self.region_header
    }

    pub(crate) fn join(&self, path: &str) -> String {
        format!("{}/{}", self.url, path.trim_start_matches('/'))
    }
}

impl DiscoverEndpointsReply {
    fn into_topology(self, region: Region) -> Result<Topology, Error> {
        if self.top.has_any_nodes() {
            return self.top.into_topology(region);
        }
        if let Some(inner) = self.data
            && inner.has_any_nodes()
        {
            return inner.into_topology(region);
        }
        Err(Error::InvalidResponse("endpoint discovery response contains no nodes".to_string()))
    }
}

impl TopologyPayload {
    fn has_any_nodes(&self) -> bool {
        [&self.openapi_nodes, &self.center_nodes, &self.infer_nodes, &self.fast_mode].into_iter().flatten().any(|nodes| !nodes.is_empty())
    }

    fn into_topology(self, region: Region) -> Result<Topology, Error> {
        let mut topology = Topology::new(region);
        let mut matched = false;

        matched |= Self::apply_public_endpoint(&mut topology.openapi, self.openapi_nodes.as_deref());
        matched |= Self::apply_public_endpoint(&mut topology.center, self.center_nodes.as_deref());
        matched |= Self::apply_public_endpoint(&mut topology.infer, self.infer_nodes.as_deref());
        matched |= Self::apply_public_endpoint(&mut topology.fast_mode, self.fast_mode.as_deref());

        if !matched {
            return Err(Error::InvalidResponse("endpoint discovery response contains no usable public nodes".to_string()));
        }

        Ok(topology)
    }

    fn apply_public_endpoint(target: &mut Endpoint, nodes: Option<&[EndpointNode]>) -> bool {
        let Some(ep) = nodes.into_iter().flatten().find_map(|node| node.to_public_endpoint(target)) else {
            return false;
        };

        *target = ep;
        true
    }
}

impl EndpointNode {
    fn to_public_endpoint(&self, fallback: &Endpoint) -> Option<Endpoint> {
        let is_public = self.node_type.as_deref().is_none_or(|t| t.trim().is_empty() || t.eq_ignore_ascii_case("public"));
        if !is_public {
            return None;
        }
        let url = self.url.as_deref().map(str::trim).filter(|u| !u.is_empty())?;
        let region_header = self.region.as_ref().and_then(RegionHeaderValue::as_non_empty).unwrap_or_else(|| fallback.region_header().to_string());
        Some(Endpoint::new(url, fallback.region(), region_header))
    }
}

impl RegionHeaderValue {
    fn as_non_empty(&self) -> Option<String> {
        match self {
            Self::Str(s) => {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Self::Int(n) => Some(n.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use bytes::Bytes;
    use uuid::Uuid;

    use super::*;
    use crate::auth::CredentialStore;
    use crate::transport::{Response, Transport};

    struct EmptyStore;

    #[async_trait]
    impl CredentialStore for EmptyStore {
        async fn load(&self) -> Result<Option<Credentials>, Error> {
            Ok(None)
        }

        async fn save(&self, _creds: &Credentials) -> Result<(), Error> {
            Ok(())
        }

        async fn remove(&self) -> Result<bool, Error> {
            Ok(false)
        }
    }

    fn test_creds(token: &str, uid: &str) -> Credentials {
        serde_json::from_value(serde_json::json!({
            "region": "intl",
            "device_token": token,
            "refresh_token": "",
            "uid": uid,
            "data_policy_agreed": true,
        }))
        .unwrap()
    }

    fn stub_response(status: u16, body: impl Into<Bytes>) -> Response {
        let bytes = body.into();
        Response::from_stream(status, Box::pin(futures_util::stream::once(async move { Ok(bytes) })))
    }

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-ep-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    struct StubTransport {
        responses: Mutex<VecDeque<Response>>,
        captured: Mutex<Vec<Request>>,
    }

    impl StubTransport {
        fn new(responses: Vec<Response>) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(responses)),
                captured: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl Transport for StubTransport {
        async fn send(&self, req: Request) -> Result<Response, Error> {
            self.captured.lock().unwrap().push(req);
            Ok(self.responses.lock().unwrap().pop_front().expect("unexpected request"))
        }
    }

    fn make_resolver(transport: Arc<StubTransport>, discovery: bool) -> EndpointResolver {
        let http = HttpTransport::from(transport);
        let device = test_device();
        let session = Arc::new(Session::new(http.clone(), device.clone(), Arc::new(EmptyStore)));
        EndpointResolver::new(http, device, session, discovery)
    }

    #[tokio::test]
    async fn test_discovery_request_headers() {
        let transport = Arc::new(StubTransport::new(vec![stub_response(503, ""), stub_response(503, ""), stub_response(503, "")]));
        let resolver = make_resolver(Arc::clone(&transport), false);
        let intl_center = Topology::new(Region::Intl).center;
        let cn_center = Topology::new(Region::Cn).center;
        let creds = test_creds("dt-ent", "uid-ent");

        let _ = resolver.fetch_topology(&intl_center, PUBLIC_ENDPOINTS_PATH, None).await;
        let _ = resolver.fetch_topology(&intl_center, ENTERPRISE_ENDPOINTS_PATH, Some(&creds)).await;
        let _ = resolver.fetch_topology(&cn_center, PUBLIC_ENDPOINTS_PATH, None).await;

        let captured = transport.captured.lock().unwrap();
        assert_eq!(captured.len(), 3);

        let pub_headers = &captured[0].headers;
        assert_eq!(pub_headers.len(), 4);
        assert_eq!(pub_headers.get("X-Qoder-Region"), Some("2"));
        assert!(!pub_headers.contains("X-Request-ID"));

        let ent_headers = &captured[1].headers;
        assert_eq!(ent_headers.len(), 6);
        assert_eq!(ent_headers.get("X-Qoder-Region"), Some("2"));
        assert_eq!(ent_headers.get("Authorization"), Some("Bearer dt-ent"));
        assert_eq!(ent_headers.get("x-gw-user-id"), Some("uid-ent"));

        let cn_headers = &captured[2].headers;
        assert_eq!(cn_headers.get("X-Qoder-Region"), Some("1"));
    }

    #[tokio::test]
    async fn test_defaults_channels() {
        let transport = Arc::new(StubTransport::new(vec![]));
        let resolver = make_resolver(transport, false);

        assert_eq!(resolver.resolve_topology(Region::Intl, None).await.openapi.url, "https://api.qoder.sh");
        assert_eq!(resolver.resolve_topology(Region::Intl, None).await.openapi.region_header(), "2");
        assert_eq!(resolver.resolve_topology(Region::Intl, None).await.infer.url, "https://api.qoder.sh");
        assert_eq!(resolver.resolve_topology(Region::Intl, None).await.fast_mode.url, "https://global.qoder.com.cn");
        assert_eq!(resolver.resolve_topology(Region::Intl, None).await.fast_mode.region_header(), "6");
        assert_eq!(resolver.resolve_topology(Region::Cn, None).await.fast_mode.url, "https://gateway.qoder.com.cn");
    }

    #[tokio::test(start_paused = true)]
    async fn test_discovery_prefers_enterprise_caches_and_refreshes_after_ttl() {
        let payload1 = r#"{
            "openapiNodes":[{"url":"https://ent-openapi.qoder.sh","region":"21","type":"public"}],
            "inferNodes":[{"url":"https://ent-infer.qoder.sh","region":"31","type":"public"}]
        }"#;
        let payload2 = r#"{
            "inferNodes":[{"url":"https://ent-infer-v2.qoder.sh","region":"32","type":"public"}]
        }"#;
        let transport = Arc::new(StubTransport::new(vec![
            stub_response(200, b64::encode(payload1.as_bytes())),
            stub_response(200, b64::encode(payload2.as_bytes())),
        ]));
        let resolver = make_resolver(Arc::clone(&transport), true);
        let creds = test_creds("dt-ent", "uid-ent");

        let ep1 = resolver.resolve_topology(Region::Intl, Some(&creds)).await.infer;
        assert_eq!(ep1.url, "https://ent-infer.qoder.sh");
        assert_eq!(ep1.region_header(), "31");

        tokio::time::advance(Duration::from_secs(120)).await;
        let ep_cached = resolver.resolve_topology(Region::Intl, Some(&creds)).await.infer;
        assert_eq!(ep_cached.url, "https://ent-infer.qoder.sh");
        assert_eq!(transport.captured.lock().unwrap().len(), 1);

        tokio::time::advance(Duration::from_secs(200)).await;
        let ep2 = resolver.resolve_topology(Region::Intl, Some(&creds)).await.infer;
        assert_eq!(ep2.url, "https://ent-infer-v2.qoder.sh");
        assert_eq!(ep2.region_header(), "32");
        assert_eq!(transport.captured.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn test_discovery_falls_back_from_enterprise_to_public_and_defaults() {
        let payload = r#"{"inferNodes":[{"url":"https://pub-infer.qoder.sh","region":"33","type":"public"}]}"#;
        let transport = Arc::new(StubTransport::new(vec![stub_response(503, "busy"), stub_response(200, b64::encode(payload.as_bytes()))]));
        let resolver = make_resolver(Arc::clone(&transport), true);

        let creds = test_creds("dt-fb", "uid-fb");

        let ep = resolver.resolve_topology(Region::Intl, Some(&creds)).await.infer;
        assert_eq!(ep.url, "https://pub-infer.qoder.sh");
        assert_eq!(ep.region_header(), "33");

        let captured = transport.captured.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured[0].url.ends_with(ENTERPRISE_ENDPOINTS_PATH));
        assert!(captured[1].url.ends_with(PUBLIC_ENDPOINTS_PATH));
    }

    #[tokio::test]
    async fn test_region_cache_locks_are_independent() {
        let cn_payload = r#"{"inferNodes":[{"url":"https://cn-infer.qoder.com.cn","region":"11","type":"public"}]}"#;
        let transport = Arc::new(StubTransport::new(vec![stub_response(200, b64::encode(cn_payload.as_bytes()))]));
        let resolver = make_resolver(transport, true);

        // 模拟 Intl 正在持写锁刷新时，Cn 区域仍可独立完成发现与读取
        let _intl_write_guard = resolver.cache.slot(Region::Intl).write().await;
        let cn_ep = tokio::time::timeout(Duration::from_secs(1), resolver.resolve_topology(Region::Cn, None))
            .await
            .expect("Cn region must not be blocked by Intl write lock")
            .infer;
        assert_eq!(cn_ep.url, "https://cn-infer.qoder.com.cn");
        assert_eq!(cn_ep.region_header(), "11");
    }

    #[test]
    fn test_parse_topology_selects_public_nodes_and_rejects_empty() {
        let raw = r#"{
            "openapiNodes": [
                {"url": "https://vpc.internal.local", "region": "99", "type": "vpc"},
                {"url": "https://openapi-new.qoder.sh/", "region": 2, "type": "public"}
            ],
            "inferNodes": [{"url": "https://infer-new.qoder.sh", "region": "30"}]
        }"#;
        let topo = serde_json::from_str::<DiscoverEndpointsReply>(raw).unwrap().into_topology(Region::Intl).unwrap();
        assert_eq!(topo.openapi.url, "https://openapi-new.qoder.sh");
        assert_eq!(topo.infer.url, "https://infer-new.qoder.sh");
        assert_eq!(topo.fast_mode.url, "https://global.qoder.com.cn");

        let empty = serde_json::from_str::<DiscoverEndpointsReply>("{}").unwrap();
        assert!(matches!(empty.into_topology(Region::Intl), Err(Error::InvalidResponse(_))));
    }
}
