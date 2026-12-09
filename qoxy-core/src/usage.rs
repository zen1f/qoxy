//! 账号额度域契约与编排服务：[`UsageOverview`]、[`UsageSummary`]、[`UsageError`]、[`UsageService`] 与 [`AccountUsage`]

use std::sync::Arc;

use async_trait::async_trait;
pub use qoxy_provider::UsageOverview;
use qoxy_provider::{AccountUsage as ProviderAccountUsage, ProviderError, UsageProvider, UserPlan};

use crate::auth::AccountAuth;

/// 归一化后的账号套餐与额度摘要值对象
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    pub plan_name: String,
    pub quota_exceeded: bool,
    pub used_percentage: Option<f64>,
}

/// 账号额度域错误
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum UsageError {
    /// 上游凭证缺失或已失效
    #[error("upstream not authenticated: {0}")]
    NotAuthenticated(String),
    /// 上游额度查询失败
    #[error("upstream usage error: {0}")]
    Upstream(String),
}

/// 账号额度域入站领域服务 Trait
#[async_trait]
pub trait UsageService: Send + Sync + 'static {
    /// 查询完整套餐与额度总览
    async fn fetch_overview(&self) -> Result<UsageOverview, UsageError>;

    /// 查询归一化后的套餐与额度摘要
    async fn fetch_summary(&self) -> Result<UsageSummary, UsageError>;
}

/// 账号额度域核心编排服务：拉取上游额度总览、归一化摘要并在 `InvalidGrant` 时推进认证过期状态
pub struct AccountUsage {
    auth: Arc<AccountAuth>,
    provider: Arc<dyn UsageProvider>,
}

impl AccountUsage {
    pub const fn new(provider: Arc<dyn UsageProvider>, auth: Arc<AccountAuth>) -> Self {
        Self { auth, provider }
    }
}

#[async_trait]
impl UsageService for AccountUsage {
    async fn fetch_overview(&self) -> Result<UsageOverview, UsageError> {
        match self.provider.fetch_usage_overview().await {
            Ok(overview) => Ok(overview),
            Err(err @ ProviderError::InvalidGrant { .. }) => {
                tracing::warn!(error = %err, "credentials expired while fetching usage");
                self.auth.mark_expired();
                Err(UsageError::NotAuthenticated(err.to_string()))
            }
            Err(ProviderError::Unauthenticated) => Err(UsageError::NotAuthenticated("not authenticated".to_string())),
            Err(err) => {
                tracing::error!(error = %err, "failed to fetch account usage");
                Err(UsageError::Upstream(err.to_string()))
            }
        }
    }

    async fn fetch_summary(&self) -> Result<UsageSummary, UsageError> {
        let overview = self.fetch_overview().await?;
        Ok(summarize_overview(&overview))
    }
}

fn summarize_overview(overview: &UsageOverview) -> UsageSummary {
    match &overview.usage {
        ProviderAccountUsage::Standard { usage } => UsageSummary {
            plan_name: resolve_plan_name(&overview.plan, false),
            quota_exceeded: usage.is_quota_exceeded,
            used_percentage: Some(usage.used_percentage()),
        },
        ProviderAccountUsage::Enterprise { .. } => UsageSummary {
            plan_name: resolve_plan_name(&overview.plan, true),
            quota_exceeded: false,
            used_percentage: None,
        },
    }
}

fn resolve_plan_name(plan: &UserPlan, is_enterprise: bool) -> String {
    if let Some(name) = plan.plan_tier_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }

    if let Some(tier) = plan.plan_tier.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return tier.to_string();
    }

    let user_type = plan.user_type.trim();
    if !user_type.is_empty() {
        if user_type.eq_ignore_ascii_case("enterprise") {
            return "Enterprise".to_string();
        }
        return user_type.to_string();
    }

    if is_enterprise { "Enterprise".to_string() } else { "Unknown".to_string() }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use qoxy_provider::{AuthProvider, CreditUsage, EnterpriseUsage, LoginSession, OrganizationResourcePackage};

    use super::*;
    use crate::auth::{AccountRegion, AuthService, AuthState};

    struct FixedAuthProvider(AuthState);

    struct StubUsageProvider {
        response: Mutex<Option<Result<UsageOverview, ProviderError>>>,
    }

    #[async_trait]
    impl AuthProvider for FixedAuthProvider {
        async fn state(&self) -> AuthState {
            self.0
        }

        async fn begin_login(&self, _region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
            Err(ProviderError::Unauthenticated)
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            Ok(false)
        }
    }

    #[async_trait]
    impl UsageProvider for StubUsageProvider {
        async fn fetch_usage_overview(&self) -> Result<UsageOverview, ProviderError> {
            self.response.lock().unwrap().take().unwrap()
        }
    }

    #[tokio::test]
    async fn test_usage_summary_normalizes_standard_and_enterprise() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);

        let standard_provider = Arc::new(StubUsageProvider {
            response: Mutex::new(Some(Ok(UsageOverview {
                plan: UserPlan {
                    plan_tier_name: Some("Pro".to_string()),
                    user_type: "pro".to_string(),
                    ..UserPlan::default()
                },
                usage: ProviderAccountUsage::Standard {
                    usage: Box::new(CreditUsage {
                        is_quota_exceeded: false,
                        total_usage_percentage: 42.5,
                        ..CreditUsage::default()
                    }),
                },
            }))),
        });
        let standard = AccountUsage::new(standard_provider, Arc::clone(&auth));
        let summary = standard.fetch_summary().await.unwrap();
        assert_eq!(summary.plan_name, "Pro");
        assert!(!summary.quota_exceeded);
        assert_eq!(summary.used_percentage, Some(42.5));

        let enterprise_provider = Arc::new(StubUsageProvider {
            response: Mutex::new(Some(Ok(UsageOverview {
                plan: UserPlan {
                    user_type: "enterprise".to_string(),
                    ..UserPlan::default()
                },
                usage: ProviderAccountUsage::Enterprise {
                    usage: EnterpriseUsage::default(),
                },
            }))),
        });
        let enterprise = AccountUsage::new(enterprise_provider, auth);
        let ent_summary = enterprise.fetch_summary().await.unwrap();
        assert_eq!(ent_summary.plan_name, "Enterprise");
        assert!(!ent_summary.quota_exceeded);
        assert_eq!(ent_summary.used_percentage, None);
    }

    #[tokio::test]
    async fn test_usage_summary_uses_org_resource_package_when_total_percentage_is_zero() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let provider = Arc::new(StubUsageProvider {
            response: Mutex::new(Some(Ok(UsageOverview {
                plan: UserPlan {
                    plan_tier_name: Some("Enterprise".to_string()),
                    user_type: "enterprise".to_string(),
                    ..UserPlan::default()
                },
                usage: ProviderAccountUsage::Standard {
                    usage: Box::new(CreditUsage {
                        total_usage_percentage: 0.0,
                        org_resource_package: Some(OrganizationResourcePackage {
                            cap: 20_000.0,
                            used: 2_224.0,
                            remaining: 17_776.0,
                            percentage: 0.11,
                            available: true,
                            ..OrganizationResourcePackage::default()
                        }),
                        ..CreditUsage::default()
                    }),
                },
            }))),
        });
        let service = AccountUsage::new(provider, auth);
        let summary = service.fetch_summary().await.unwrap();

        assert_eq!(summary.plan_name, "Enterprise");
        assert!(!summary.quota_exceeded);
        assert!((summary.used_percentage.unwrap() - 11.12).abs() < 1e-6);
    }

    #[tokio::test]
    async fn test_usage_invalid_grant_marks_auth_expired() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Cn }))).await);
        let provider = Arc::new(StubUsageProvider {
            response: Mutex::new(Some(Err(ProviderError::InvalidGrant { detail: "revoked".to_string() }))),
        });
        let service = AccountUsage::new(provider, Arc::clone(&auth));

        let err = service.fetch_summary().await.unwrap_err();
        assert!(matches!(err, UsageError::NotAuthenticated(_)));
        assert_eq!(auth.state(), AuthState::Expired);
    }
}
