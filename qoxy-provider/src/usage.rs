//! 运行期共享账号额度、订阅套餐总览模型与提供者契约（[`UsageProvider`]）

use async_trait::async_trait;
use serde::Serialize;

use crate::ProviderError;

/// 单个额度池明细
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct QuotaBucket {
    /// 上限值
    pub cap: f64,
    /// 已用额度
    pub used: f64,
    /// 单位
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 总额度
    pub total: f64,
    /// 剩余额度
    pub remaining: f64,
    /// 使用百分比
    pub percentage: f64,

    /// 是否可用
    pub available: bool,
    /// 详情链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_url: Option<String>,
}

/// 企业共享资源包额度
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct OrganizationResourcePackage {
    /// 组织标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<String>,

    /// 上限额度
    pub cap: f64,
    /// 已用额度
    pub used: f64,
    /// 单位
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 总额度
    pub total: f64,
    /// 剩余额度
    pub remaining: f64,
    /// 使用百分比
    pub percentage: f64,

    /// 是否可用
    pub available: bool,
    /// 详情链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_url: Option<String>,
}

/// 专属资源包明细
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct DedicatedResourcePackage {
    /// 资源包标识
    pub id: String,
    /// 资源包名称
    pub name: String,
    /// 资源包说明
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// 已用额度
    pub used: f64,
    /// 单位
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 总额度
    pub total: f64,
    /// 剩余额度
    pub remaining: f64,
    /// 使用百分比
    pub percentage: f64,

    /// 状态
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// 是否可用
    pub available: bool,
    /// 到期时间戳（13 位毫秒）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

/// 账号积分额度明细
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct CreditUsage {
    /// 用户标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// 用户类型
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_type: Option<String>,
    /// 计费单位类型（如 `"credits"`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_type: Option<String>,

    /// 是否已超额
    pub is_quota_exceeded: bool,
    /// 套餐额度是否按比例折算
    pub is_plan_quota_prorated: bool,
    /// 总使用比例（上游通常为 `0.0..=1.0`，兼容 `0.0..=100.0`）
    pub total_usage_percentage: f64,

    /// 到期时间戳（13 位毫秒）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// 重置时间戳（13 位毫秒）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_at: Option<i64>,
    /// 升级链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upgrade_url: Option<String>,
    /// 加量包购买链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_credits_url: Option<String>,

    /// 个人套餐额度
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_quota: Option<QuotaBucket>,
    /// 加量包额度
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_on_quota: Option<QuotaBucket>,
    /// 企业共享资源包额度
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_resource_package: Option<OrganizationResourcePackage>,
    /// 专属资源包列表
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dedicated_resource_packages: Vec<DedicatedResourcePackage>,
}

/// 企业跳转模式额度信息
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct EnterpriseUsage {
    /// 打开方式（如 `externalBrowser`、`systemDeepLink`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_mode: Option<String>,
    /// 详情跳转链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_url: Option<String>,
    /// 兜底链接
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_url: Option<String>,
}

/// 账号额度形态（标准积分额度或企业跳转模式）
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum AccountUsage {
    /// 标准积分与资源包额度明细
    Standard {
        /// 额度明细
        usage: Box<CreditUsage>,
    },
    /// 企业跳转模式
    Enterprise {
        /// 企业跳转配置
        usage: EnterpriseUsage,
    },
}

/// 订阅所属组织信息
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct UserOrganization {
    /// 组织标识
    pub org_id: String,
    /// 组织名称
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    /// 角色名称
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    /// 是否被暂停
    pub is_suspended: bool,
    /// 是否可管理订阅
    pub can_manage_subscriptions: bool,
    /// 是否开启资源包特性
    pub resource_package_feature_enabled: bool,
}

/// 账号功能权限开关集合
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct FeaturePermissions {
    /// Wiki 权限
    pub wiki: bool,
    /// Quest 权限
    pub quest: bool,
    /// Code Review 权限
    pub code_review: bool,
    /// Commit 索引权限
    pub commit_indexing: bool,
    /// Wiki 文件数上限
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wiki_file_count: Option<u64>,
}

/// 账号订阅套餐与权益
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct UserPlan {
    /// 套餐档位标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_tier: Option<String>,
    /// 用户类型（如 `Free` / `Pro` / `enterprise`）
    pub user_type: String,
    /// 套餐档位展示名
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_tier_name: Option<String>,

    /// 是否续订
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_renewed: Option<bool>,
    /// 是否付费套餐
    pub is_paid_plan: bool,
    /// 是否最高档位
    pub is_highest_tier: bool,
    /// 是否个人版
    pub is_personal_version: bool,

    /// 所属组织信息
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<UserOrganization>,
    /// 功能权限集合
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_allowed: Option<FeaturePermissions>,

    /// 套餐结束时间（13 位毫秒时间戳）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<i64>,
    /// 套餐开始时间（13 位毫秒时间戳）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_date: Option<i64>,
}

/// 聚合后的账号额度与订阅套餐总览
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageOverview {
    /// 订阅套餐与权益信息
    pub plan: UserPlan,
    /// 账号额度信息（积分/资源包或企业跳转）
    pub usage: AccountUsage,
}

/// 运行期账号额度与订阅套餐提供者契约
#[async_trait]
pub trait UsageProvider: Send + Sync {
    /// 拉取聚合后的账号额度与订阅套餐总览
    async fn fetch_usage_overview(&self) -> Result<UsageOverview, ProviderError>;
}

impl CreditUsage {
    /// 返回归一化后的已用百分比（`0.0..=100.0`）：优先汇总全部有效额度桶的已用与上限，
    /// 无有效上限时依次回退到 `org_resource_package` 比例与 `total_usage_percentage`
    pub fn used_percentage(&self) -> f64 {
        if let Some(pct) = self.buckets_used_percentage() {
            return pct;
        }

        if let Some(pct) = self.org_resource_package.as_ref().and_then(OrganizationResourcePackage::used_percentage) {
            return pct;
        }

        ratio_to_percentage(self.total_usage_percentage)
    }

    fn buckets_used_percentage(&self) -> Option<f64> {
        let (used, limit) = self
            .user_quota
            .iter()
            .chain(self.add_on_quota.iter())
            .filter_map(QuotaBucket::used_and_limit)
            .chain(self.org_resource_package.iter().filter_map(OrganizationResourcePackage::used_and_limit))
            .chain(self.dedicated_resource_packages.iter().filter_map(DedicatedResourcePackage::used_and_limit))
            .fold((0.0, 0.0), |(u, l), (bu, bl)| (u + bu, l + bl));

        (limit > 0.0).then(|| (used / limit * 100.0).clamp(0.0, 100.0))
    }
}

impl OrganizationResourcePackage {
    /// 返回企业资源包已用百分比（`0.0..=100.0`）
    pub fn used_percentage(&self) -> Option<f64> {
        if let Some((used, limit)) = self.used_and_limit() {
            return Some((used / limit * 100.0).clamp(0.0, 100.0));
        }

        (self.available && self.percentage > 0.0).then(|| ratio_to_percentage(self.percentage))
    }

    fn used_and_limit(&self) -> Option<(f64, f64)> {
        if !self.available && self.used <= 0.0 {
            return None;
        }

        let limit = quota_limit(self.total, self.cap, self.used, self.remaining);
        (limit > 0.0).then_some((self.used, limit))
    }
}

impl QuotaBucket {
    fn used_and_limit(&self) -> Option<(f64, f64)> {
        if !self.available && self.used <= 0.0 {
            return None;
        }

        let limit = quota_limit(self.total, self.cap, self.used, self.remaining);
        (limit > 0.0).then_some((self.used, limit))
    }
}

impl DedicatedResourcePackage {
    fn used_and_limit(&self) -> Option<(f64, f64)> {
        if !self.available && self.used <= 0.0 {
            return None;
        }

        let limit = quota_limit(self.total, 0.0, self.used, self.remaining);
        (limit > 0.0).then_some((self.used, limit))
    }
}

fn quota_limit(total: f64, cap: f64, used: f64, remaining: f64) -> f64 {
    if total > 0.0 {
        return total;
    }

    if cap > 0.0 {
        return cap;
    }

    used + remaining
}

fn ratio_to_percentage(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }

    if value <= 1.0 {
        return (value * 100.0).clamp(0.0, 100.0);
    }

    value.clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_credit_usage_aggregates_all_buckets_ignoring_total_percentage() {
        let usage = CreditUsage {
            total_usage_percentage: 1.0,
            add_on_quota: Some(QuotaBucket {
                used: 100.0,
                total: 100.0,
                remaining: 0.0,
                percentage: 1.0,
                available: false,
                ..QuotaBucket::default()
            }),
            org_resource_package: Some(OrganizationResourcePackage {
                cap: 20_000.0,
                used: 931.0,
                remaining: 19_069.0,
                percentage: 0.05,
                available: true,
                ..OrganizationResourcePackage::default()
            }),
            ..CreditUsage::default()
        };

        let expected = (100.0 + 931.0) / (100.0 + 20_000.0) * 100.0;
        assert!((usage.used_percentage() - expected).abs() < 1e-6);
    }

    #[test]
    fn test_credit_usage_falls_back_to_total_usage_percentage_when_buckets_empty() {
        let ratio = CreditUsage {
            total_usage_percentage: 0.425,
            ..CreditUsage::default()
        };
        assert!((ratio.used_percentage() - 42.5).abs() < 1e-6);

        let full_ratio = CreditUsage {
            total_usage_percentage: 1.0,
            ..CreditUsage::default()
        };
        assert!((full_ratio.used_percentage() - 100.0).abs() < 1e-6);

        let already_percent = CreditUsage {
            total_usage_percentage: 42.5,
            ..CreditUsage::default()
        };
        assert!((already_percent.used_percentage() - 42.5).abs() < 1e-6);
    }

    #[test]
    fn test_credit_usage_falls_back_to_org_resource_package() {
        let usage = CreditUsage {
            total_usage_percentage: 0.0,
            org_resource_package: Some(OrganizationResourcePackage {
                cap: 20_000.0,
                used: 2_224.0,
                total: 0.0,
                remaining: 17_776.0,
                percentage: 0.11,
                available: true,
                ..OrganizationResourcePackage::default()
            }),
            ..CreditUsage::default()
        };

        assert!((usage.used_percentage() - 11.12).abs() < 1e-6);
    }

    #[test]
    fn test_org_resource_package_percentage_fallback_and_availability() {
        let ratio_only = OrganizationResourcePackage {
            percentage: 0.11,
            available: true,
            ..OrganizationResourcePackage::default()
        };
        assert!((ratio_only.used_percentage().unwrap() - 11.0).abs() < 1e-6);

        let exhausted = OrganizationResourcePackage {
            cap: 20_000.0,
            used: 20_000.0,
            remaining: 0.0,
            available: false,
            ..OrganizationResourcePackage::default()
        };
        assert!((exhausted.used_percentage().unwrap() - 100.0).abs() < 1e-6);

        let disabled = OrganizationResourcePackage {
            cap: 20_000.0,
            used: 0.0,
            remaining: 20_000.0,
            available: false,
            ..OrganizationResourcePackage::default()
        };
        assert!(disabled.used_percentage().is_none());
    }

    #[test]
    fn test_credit_usage_falls_back_to_quota_buckets_and_zero_when_empty() {
        let with_buckets = CreditUsage {
            total_usage_percentage: 0.0,
            user_quota: Some(QuotaBucket {
                used: 400.0,
                total: 1_000.0,
                remaining: 600.0,
                available: true,
                ..QuotaBucket::default()
            }),
            add_on_quota: Some(QuotaBucket {
                used: 100.0,
                total: 500.0,
                remaining: 400.0,
                available: true,
                ..QuotaBucket::default()
            }),
            dedicated_resource_packages: vec![DedicatedResourcePackage {
                used: 500.0,
                total: 500.0,
                remaining: 0.0,
                available: false,
                ..DedicatedResourcePackage::default()
            }],
            ..CreditUsage::default()
        };
        assert!((with_buckets.used_percentage() - 50.0).abs() < 1e-6);

        let empty = CreditUsage::default();
        assert!((empty.used_percentage() - 0.0).abs() < 1e-6);
    }
}
