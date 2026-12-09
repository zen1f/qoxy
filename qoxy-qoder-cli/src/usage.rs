//! 账号额度与订阅套餐提供者（[`UsageProvider`]）
//!
//! 并发拉取 `GET <openapi>/sash/api/v2/me/usage`（非标准形态自动降级 `/api/v2/quota/usage`）与 `GET <openapi>/api/v2/user/plan`。

use std::sync::Arc;

use async_trait::async_trait;
use qoxy_provider as provider;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::client::{Client, OpenApiRequest};
use crate::endpoint::EndpointResolver;
use crate::{Error, b64};

const ACCOUNT_USAGE_PATH: &str = "/sash/api/v2/me/usage";
const QUOTA_USAGE_PATH: &str = "/api/v2/quota/usage";
const USER_PLAN_PATH: &str = "/api/v2/user/plan";

/// Qoder CLI 账号额度与订阅套餐提供者
#[derive(Debug, Clone)]
pub struct UsageProvider {
    client: Arc<Client>,
    endpoints: Arc<EndpointResolver>,
}

#[derive(Deserialize)]
struct QuotaBucket {
    #[serde(default)]
    cap: f64,
    #[serde(default)]
    used: f64,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    total: f64,
    #[serde(default)]
    remaining: f64,
    #[serde(default)]
    percentage: f64,

    #[serde(default)]
    available: bool,
    #[serde(default, alias = "detailUrl")]
    detail_url: Option<String>,
}

#[derive(Deserialize)]
struct OrganizationResourcePackage {
    #[serde(default, alias = "organizationId")]
    organization_id: Option<String>,

    #[serde(default)]
    cap: f64,
    #[serde(default)]
    used: f64,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    total: f64,
    #[serde(default)]
    remaining: f64,
    #[serde(default)]
    percentage: f64,

    #[serde(default)]
    available: bool,
    #[serde(default, alias = "detailUrl")]
    detail_url: Option<String>,
}

#[derive(Deserialize)]
struct DedicatedResourcePackage {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: Option<String>,

    #[serde(default)]
    used: f64,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    total: f64,
    #[serde(default)]
    remaining: f64,
    #[serde(default)]
    percentage: f64,

    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    available: bool,
    #[serde(default, alias = "expiresAt")]
    expires_at: Option<i64>,
}

/// 兼容 `/api/v2/quota/usage` 与 `qoderUsage` 的双命名风格（camelCase / snake_case）
#[derive(Deserialize)]
struct CreditUsage {
    #[serde(default, alias = "userId")]
    user_id: Option<String>,
    #[serde(default, alias = "userType")]
    user_type: Option<String>,
    #[serde(default, alias = "usageType")]
    usage_type: Option<String>,

    #[serde(default, alias = "isQuotaExceeded")]
    is_quota_exceeded: bool,
    #[serde(default, alias = "isPlanQuotaProrated")]
    is_plan_quota_prorated: bool,
    #[serde(default, alias = "totalUsagePercentage")]
    total_usage_percentage: f64,

    #[serde(default, alias = "expiresAt")]
    expires_at: Option<i64>,
    #[serde(default, alias = "refreshAt")]
    refresh_at: Option<i64>,
    #[serde(default, alias = "upgradeUrl")]
    upgrade_url: Option<String>,
    #[serde(default, alias = "addCreditsUrl")]
    add_credits_url: Option<String>,

    #[serde(default, alias = "userQuota")]
    user_quota: Option<QuotaBucket>,
    #[serde(default, alias = "addOnQuota")]
    add_on_quota: Option<QuotaBucket>,
    #[serde(default, alias = "orgResourcePackage")]
    org_resource_package: Option<OrganizationResourcePackage>,
    #[serde(default, alias = "dedicatedResourcePackages")]
    dedicated_resource_packages: Vec<DedicatedResourcePackage>,
}

#[derive(Deserialize)]
struct EnterpriseUsage {
    #[serde(default, alias = "openMode")]
    open_mode: Option<String>,
    #[serde(default, alias = "detailUrl")]
    detail_url: Option<String>,
    #[serde(default, alias = "fallbackUrl")]
    fallback_url: Option<String>,
}

#[derive(Deserialize)]
struct GetAccountUsageReply {
    #[serde(rename = "qoderUsage")]
    qoder_usage: Option<CreditUsage>,
    #[serde(rename = "displayMode")]
    display_mode: Option<String>,
    #[serde(rename = "enterpriseUsage")]
    enterprise_usage: Option<EnterpriseUsage>,
    #[serde(rename = "totalUsagePercentage")]
    total_usage_percentage: Option<f64>,
}

#[derive(Deserialize)]
struct UserOrganization {
    #[serde(default, alias = "orgId")]
    org_id: String,
    #[serde(default, alias = "orgName")]
    org_name: Option<String>,
    #[serde(default, alias = "roleName")]
    role_name: Option<String>,
    #[serde(default, alias = "isSuspended")]
    is_suspended: bool,
    #[serde(default, alias = "canManageSubscriptions")]
    can_manage_subscriptions: bool,
    #[serde(default, alias = "resourcePackageFeatureEnabled")]
    resource_package_feature_enabled: bool,
}

#[derive(Deserialize)]
struct FeaturePermissions {
    #[serde(default)]
    wiki: bool,
    #[serde(default)]
    quest: bool,
    #[serde(default)]
    code_review: bool,
    #[serde(default)]
    commit_indexing: bool,
    #[serde(default)]
    wiki_file_count: Option<u64>,
}

#[derive(Deserialize)]
struct UserPlan {
    #[serde(default, alias = "planTier")]
    plan_tier: Option<String>,
    #[serde(default, alias = "userType")]
    user_type: String,
    #[serde(default, alias = "planTierName", alias = "plan_name")]
    plan_tier_name: Option<String>,

    #[serde(default, alias = "isRenewed")]
    is_renewed: Option<bool>,
    #[serde(default, alias = "isPaidPlan")]
    is_paid_plan: bool,
    #[serde(default, alias = "isHighestTier")]
    is_highest_tier: bool,
    #[serde(default, alias = "isPersonalVersion")]
    is_personal_version: bool,

    #[serde(default)]
    organization: Option<UserOrganization>,
    #[serde(default)]
    feature_allowed: Option<FeaturePermissions>,

    #[serde(default, alias = "endDate")]
    end_date: Option<i64>,
    #[serde(default, alias = "startDate")]
    start_date: Option<i64>,
}

impl UsageProvider {
    /// 基于共享 [`Client`] 与 [`EndpointResolver`] 构造 [`UsageProvider`]
    pub const fn new(client: Arc<Client>, endpoints: Arc<EndpointResolver>) -> Self {
        Self { client, endpoints }
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let ep = self.endpoints.openapi().await?;
        let req = OpenApiRequest::get(ep, path).build();
        let raw = self.client.send(&req).await?.text_if_success().await?;
        serde_json::from_str(&b64::decode_or_passthrough(&raw)).map_err(Error::Deserialize)
    }

    async fn fetch_account_usage(&self) -> Result<provider::AccountUsage, Error> {
        let raw_payload: serde_json::Value = self.get_json(ACCOUNT_USAGE_PATH).await?;
        if let Some(usage) = GetAccountUsageReply::decode(raw_payload) {
            return Ok(usage);
        }

        tracing::debug!("me/usage returned non-standard payload; falling back to /api/v2/quota/usage");
        let credit_usage: CreditUsage = self.get_json(QUOTA_USAGE_PATH).await?;
        Ok(provider::AccountUsage::from(credit_usage))
    }

    async fn fetch_user_plan(&self) -> Result<provider::UserPlan, Error> {
        let plan: UserPlan = self.get_json(USER_PLAN_PATH).await?;
        Ok(provider::UserPlan::from(plan))
    }
}

#[async_trait]
impl provider::UsageProvider for UsageProvider {
    async fn fetch_usage_overview(&self) -> Result<provider::UsageOverview, provider::ProviderError> {
        let (usage, plan) = tokio::try_join!(self.fetch_account_usage(), self.fetch_user_plan())?;
        Ok(provider::UsageOverview { plan, usage })
    }
}

impl GetAccountUsageReply {
    fn decode(raw_payload: serde_json::Value) -> Option<provider::AccountUsage> {
        let raw = serde_json::from_value::<Self>(raw_payload.clone()).ok()?;

        match raw.display_mode.as_deref() {
            Some("qoder") => raw.qoder_usage.map(provider::AccountUsage::from),
            Some("enterprise") => raw.enterprise_usage.map(provider::AccountUsage::from),
            None if raw.total_usage_percentage.is_some() => serde_json::from_value::<CreditUsage>(raw_payload).ok().map(provider::AccountUsage::from),
            _ => None,
        }
    }
}

impl From<CreditUsage> for provider::AccountUsage {
    fn from(usage: CreditUsage) -> Self {
        Self::Standard {
            usage: Box::new(provider::CreditUsage::from(usage)),
        }
    }
}

impl From<CreditUsage> for provider::CreditUsage {
    fn from(usage: CreditUsage) -> Self {
        Self {
            user_id: usage.user_id,
            user_type: usage.user_type,
            usage_type: usage.usage_type,
            total_usage_percentage: usage.total_usage_percentage,
            is_quota_exceeded: usage.is_quota_exceeded,
            is_plan_quota_prorated: usage.is_plan_quota_prorated,
            expires_at: usage.expires_at,
            refresh_at: usage.refresh_at,
            add_credits_url: usage.add_credits_url,
            upgrade_url: usage.upgrade_url,
            user_quota: usage.user_quota.map(provider::QuotaBucket::from),
            add_on_quota: usage.add_on_quota.map(provider::QuotaBucket::from),
            org_resource_package: usage.org_resource_package.map(provider::OrganizationResourcePackage::from),
            dedicated_resource_packages: usage.dedicated_resource_packages.into_iter().map(provider::DedicatedResourcePackage::from).collect(),
        }
    }
}

impl From<EnterpriseUsage> for provider::AccountUsage {
    fn from(usage: EnterpriseUsage) -> Self {
        Self::Enterprise {
            usage: provider::EnterpriseUsage::from(usage),
        }
    }
}

impl From<EnterpriseUsage> for provider::EnterpriseUsage {
    fn from(usage: EnterpriseUsage) -> Self {
        Self {
            open_mode: usage.open_mode,
            detail_url: usage.detail_url,
            fallback_url: usage.fallback_url,
        }
    }
}

impl From<QuotaBucket> for provider::QuotaBucket {
    fn from(bucket: QuotaBucket) -> Self {
        Self {
            total: bucket.total,
            used: bucket.used,
            remaining: bucket.remaining,
            percentage: bucket.percentage,
            unit: bucket.unit,
            detail_url: bucket.detail_url,
            cap: bucket.cap,
            available: bucket.available,
        }
    }
}

impl From<OrganizationResourcePackage> for provider::OrganizationResourcePackage {
    fn from(pkg: OrganizationResourcePackage) -> Self {
        Self {
            organization_id: pkg.organization_id,
            total: pkg.total,
            used: pkg.used,
            cap: pkg.cap,
            remaining: pkg.remaining,
            percentage: pkg.percentage,
            available: pkg.available,
            unit: pkg.unit,
            detail_url: pkg.detail_url,
        }
    }
}

impl From<DedicatedResourcePackage> for provider::DedicatedResourcePackage {
    fn from(pkg: DedicatedResourcePackage) -> Self {
        Self {
            id: pkg.id,
            name: pkg.name,
            description: pkg.description,
            total: pkg.total,
            used: pkg.used,
            remaining: pkg.remaining,
            percentage: pkg.percentage,
            unit: pkg.unit,
            expires_at: pkg.expires_at,
            available: pkg.available,
            status: pkg.status,
        }
    }
}

impl From<UserPlan> for provider::UserPlan {
    fn from(plan: UserPlan) -> Self {
        Self {
            user_type: plan.user_type,
            plan_tier_name: plan.plan_tier_name,
            plan_tier: plan.plan_tier,
            is_personal_version: plan.is_personal_version,
            is_paid_plan: plan.is_paid_plan,
            is_renewed: plan.is_renewed,
            is_highest_tier: plan.is_highest_tier,
            organization: plan.organization.map(provider::UserOrganization::from),
            feature_allowed: plan.feature_allowed.map(provider::FeaturePermissions::from),
            start_date: plan.start_date,
            end_date: plan.end_date,
        }
    }
}

impl From<UserOrganization> for provider::UserOrganization {
    fn from(org: UserOrganization) -> Self {
        Self {
            org_id: org.org_id,
            org_name: org.org_name,
            role_name: org.role_name,
            is_suspended: org.is_suspended,
            can_manage_subscriptions: org.can_manage_subscriptions,
            resource_package_feature_enabled: org.resource_package_feature_enabled,
        }
    }
}

impl From<FeaturePermissions> for provider::FeaturePermissions {
    fn from(perms: FeaturePermissions) -> Self {
        Self {
            quest: perms.quest,
            wiki: perms.wiki,
            wiki_file_count: perms.wiki_file_count,
            commit_indexing: perms.commit_indexing,
            code_review: perms.code_review,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_account_usage_standard_enterprise_and_fallback() {
        let qoder_val = serde_json::json!({
            "displayMode": "qoder",
            "qoderUsage": {
                "userId": "u-1",
                "userType": "enterprise",
                "usageType": "credits",
                "totalUsagePercentage": 12.5,
                "isQuotaExceeded": false,
                "expiresAt": 1797004800000_i64,
                "refreshAt": 1797004800000_i64,
                "orgResourcePackage": {
                    "used": 144.0,
                    "remaining": 19856.0,
                    "percentage": 0.01,
                    "unit": "credits",
                    "cap": 20000.0,
                    "available": true
                }
            }
        });
        let Some(provider::AccountUsage::Standard { usage: credit_usage }) = GetAccountUsageReply::decode(qoder_val) else {
            unreachable!("expected Standard account usage");
        };
        assert_eq!(credit_usage.expires_at, Some(1_797_004_800_000));
        assert_eq!(credit_usage.org_resource_package.as_ref().unwrap().cap, 20_000.0);

        let ent_val = serde_json::json!({
            "displayMode": "enterprise",
            "enterpriseUsage": {
                "openMode": "externalBrowser",
                "detailUrl": "https://enterprise.example/usage"
            }
        });
        let Some(provider::AccountUsage::Enterprise { usage: enterprise_usage }) = GetAccountUsageReply::decode(ent_val) else {
            unreachable!("expected Enterprise account usage");
        };
        assert_eq!(enterprise_usage.open_mode.as_deref(), Some("externalBrowser"));
        assert!(GetAccountUsageReply::decode(serde_json::json!({"displayMode": "unknown"})).is_none());
    }
}
