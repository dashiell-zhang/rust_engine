use repository::extensions::SoftDeleteQueryExt;
use repository_core::versioned::VersionedActiveModel;
use std::collections::HashMap;

use repository::app_setting;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, IntoActiveModel, QueryFilter, QuerySelect,
};
use serde_json::json;

use application_interface::error::AppError;
use application_runtime::context::{AppContext, CurrentUser};

use crate::write_support::{
    begin_transaction, build_system_create_audit_fields, write_data_update_log_with_connection,
};

use super::models::{EditSiteDto, SiteDto};

/// 站点配置模块名
const SITE_MODULE: &str = "Site";

/// SEO 关键字配置键，保持与 NetEngine 一致
const SITE_SEO_KEYWORDS_KEY: &str = "SeoKeywords";

/// 旧版 NetEngine 误写的 SEO 关键字配置键
const SITE_SEO_KEYWORDS_LEGACY_KEY: &str = "SeoKeyWords";

/// 站点信息应用服务
pub struct SiteService<'a> {
    /// 应用层上下文
    context: AppContext<'a>,
}

impl<'a> SiteService<'a> {
    /// 创建站点信息应用服务
    pub fn new(context: AppContext<'a>) -> Self {
        Self { context }
    }

    /// 获取站点信息
    pub async fn get_site(&self) -> Result<SiteDto, AppError> {
        self.get_site_without_cache_by_connection(self.context.db)
            .await
    }

    /// 编辑站点信息
    pub async fn update_site(
        &self,
        dto: EditSiteDto,
        current_user: &CurrentUser,
    ) -> Result<bool, AppError> {
        let before_site = self.get_site_without_cache().await?;
        let values = vec![
            ("WebUrl", normalize_site_setting_value(dto.web_url)),
            (
                "ManagerName",
                normalize_site_setting_value(dto.manager_name),
            ),
            (
                "ManagerAddress",
                normalize_site_setting_value(dto.manager_address),
            ),
            (
                "ManagerPhone",
                normalize_site_setting_value(dto.manager_phone),
            ),
            (
                "ManagerEmail",
                normalize_site_setting_value(dto.manager_email),
            ),
            (
                "RecordNumber",
                normalize_site_setting_value(dto.record_number),
            ),
            ("SeoTitle", normalize_site_setting_value(dto.seo_title)),
            (
                SITE_SEO_KEYWORDS_KEY,
                normalize_site_setting_value(dto.seo_keywords),
            ),
            (
                "SeoDescription",
                normalize_site_setting_value(dto.seo_description),
            ),
            ("FootCode", normalize_site_setting_value(dto.foot_code)),
        ];

        let tx = begin_transaction(self.context.db).await?;
        for (key, value) in &values {
            if let Some(value) = value.as_deref() {
                self.upsert_site_setting(&tx, key, value).await?;
            }
        }

        let after_site = self.get_site_without_cache_by_connection(&tx).await?;
        write_data_update_log_with_connection(
            &tx,
            self.context.id_generator,
            "AppSetting",
            0,
            "update_site",
            Some(json!(before_site)),
            Some(json!(after_site)),
            Some(current_user),
        )
        .await?;
        tx.commit()
            .await
            .map_err(|error| AppError::internal(format!("提交事务失败: {error}")))?;

        Ok(true)
    }

    /// 获取不走缓存的站点信息
    async fn get_site_without_cache(&self) -> Result<SiteDto, AppError> {
        self.get_site_without_cache_by_connection(self.context.db)
            .await
    }

    /// 通过指定连接获取不走缓存的站点信息
    async fn get_site_without_cache_by_connection<C>(&self, db: &C) -> Result<SiteDto, AppError>
    where
        C: ConnectionTrait,
    {
        let values = app_setting::Entity::find()
            .filter(app_setting::Column::Module.eq(SITE_MODULE))
            .select_only()
            .columns([app_setting::Column::Key, app_setting::Column::Value])
            .into_tuple::<(String, String)>()
            .all(db)
            .await
            .map_err(to_app_error)?;

        Ok(map_site_dto(values))
    }

    /// 写入单个站点配置
    async fn upsert_site_setting<C>(&self, db: &C, key: &str, value: &str) -> Result<(), AppError>
    where
        C: ConnectionTrait + sea_orm::TransactionTrait,
    {
        let mut models = app_setting::Entity::find()
            .filter(app_setting::Column::Module.eq(SITE_MODULE))
            .filter(app_setting::Column::Key.is_in(site_setting_key_candidates(key)))
            .not_deleted(app_setting::Column::DeleteTime)
            .all(db)
            .await
            .map_err(to_app_error)?;

        let model = models
            .iter()
            .position(|item| item.key == key)
            .map(|index| models.swap_remove(index))
            .or_else(|| models.pop());

        match model {
            Some(model) => {
                let mut active = model.into_active_model();
                active.key = Set(key.to_string());
                active.value = Set(value.to_string());
                active.delete_time = Set(None);
                active
                    .update_versioned(db)
                    .await
                    .map_err(|error| AppError::internal(format!("更新站点配置失败: {error}")))?;
            }
            None => {
                let setting_id = self.context.id_generator.get_id().await.map_err(|error| {
                    AppError::internal(format!("生成站点配置主键失败: {error}"))
                })?;
                // 站点配置属于系统初始化写入 这里统一走系统审计字段
                let audit_fields = build_system_create_audit_fields();

                app_setting::ActiveModel {
                    row_version: Default::default(),
                    id: Set(setting_id),
                    module: Set(SITE_MODULE.to_string()),
                    group_id: Set(None),
                    key: Set(key.to_string()),
                    value: Set(value.to_string()),
                    create_time: Set(audit_fields.create_time),
                    delete_time: Set(audit_fields.delete_time),
                }
                .insert_versioned(db)
                .await
                .map_err(|error| AppError::internal(format!("创建站点配置失败: {error}")))?;
            }
        }

        Ok(())
    }
}

/// 将配置实体映射为站点信息
fn map_site_dto(values: Vec<(String, String)>) -> SiteDto {
    let mut map: HashMap<_, _> = values.into_iter().collect();

    SiteDto {
        web_url: map.remove("WebUrl"),
        manager_name: map.remove("ManagerName"),
        manager_address: map.remove("ManagerAddress"),
        manager_phone: map.remove("ManagerPhone"),
        manager_email: map.remove("ManagerEmail"),
        record_number: map.remove("RecordNumber"),
        seo_title: map.remove("SeoTitle"),
        seo_keywords: map
            .remove(SITE_SEO_KEYWORDS_KEY)
            .or_else(|| map.remove(SITE_SEO_KEYWORDS_LEGACY_KEY)),
        seo_description: map.remove("SeoDescription"),
        foot_code: map.remove("FootCode"),
    }
}

/// 站点配置值规范化
///
/// 与 NetEngine 对齐：`None` 表示跳过更新；空字符串仍然会写入，用于显式清空配置。
fn normalize_site_setting_value(value: Option<String>) -> Option<String> {
    value.map(|item| item.trim().to_string())
}

/// 获取站点配置键候选列表
fn site_setting_key_candidates(key: &str) -> Vec<&str> {
    if key == SITE_SEO_KEYWORDS_KEY {
        vec![SITE_SEO_KEYWORDS_KEY, SITE_SEO_KEYWORDS_LEGACY_KEY]
    } else {
        vec![key]
    }
}

/// 将数据库错误转换为应用层错误
fn to_app_error(error: sea_orm::DbErr) -> AppError {
    AppError::internal(error.to_string())
}

mod webapi_impl {
    use super::SiteService;

    use application_interface::error::AppError;
    use application_model::site::models::{EditSiteDto, SiteDto};
    use application_runtime::context::{CurrentUser, WebApiContext};

    /// WebAPI 宿主站点应用服务
    pub struct SiteWebApiService<'a> {
        /// 应用层上下文
        context: WebApiContext<'a>,
    }

    impl<'a> SiteWebApiService<'a> {
        /// 创建 WebAPI 宿主特化站点应用服务
        pub fn new(context: WebApiContext<'a>) -> Self {
            Self { context }
        }

        /// 获取站点信息
        pub async fn get_site(&self) -> Result<SiteDto, AppError> {
            SiteService::new(self.context.app).get_site().await
        }

        /// 更新站点信息
        pub async fn update_site(
            &self,
            dto: EditSiteDto,
            current_user: &CurrentUser,
        ) -> Result<bool, AppError> {
            SiteService::new(self.context.app)
                .update_site(dto, current_user)
                .await
        }
    }
}

pub use webapi_impl::SiteWebApiService;
