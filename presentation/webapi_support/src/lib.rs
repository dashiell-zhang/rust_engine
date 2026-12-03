use application_service_payment::pay::service::PayService;
#[cfg(feature = "llm")]
pub mod llm_resources;
pub mod resources;
pub mod services;
use application_interface::error::AppError;
use application_model::authorize::models::PermissionRouteSyncItem;
use application_model::shared::current_user::CurrentUser;
use application_service::region::service::{RegionService, RegionWebApiService};
use application_service::{
    app_setting::service::AppSettingService,
    article::service::{ArticleService, ArticleWebApiService},
    authorize::service::AuthorizeService,
    base::BaseService,
    file::service::FileService,
    link::service::{LinkService, LinkWebApiService},
    log::service::LogManageService,
    permission_route::service::PermissionRouteService,
    role::service::RoleService,
    site::service::{SiteService, SiteWebApiService},
    task_center::service::TaskCenterService,
    user::service::{UserService, UserWebApiService},
};
use async_trait::async_trait;
use resources::BusinessResources;
use source_generator_runtime::generate_direct_service_factory;
use std::sync::Arc;
use webapi_core::host::{application::WebApiApplication, state::AppState};

/// 运行入口拥有的业务装配适配器，服务借用宿主资源的生命周期而非临时适配器。
pub struct WebApiApplicationAdapter<'a> {
    state: &'a AppState,
}
impl<'a> WebApiApplicationAdapter<'a> {
    pub fn new(state: &'a AppState) -> Self {
        Self { state }
    }
}

pub trait WebApiApplicationExt {
    fn business_resources(&self) -> &BusinessResources;
    fn services(&self) -> services::Services<'_>;
}
impl WebApiApplicationExt for AppState {
    fn business_resources(&self) -> &BusinessResources {
        self.resources
            .get()
            .expect("业务特性必须通过宿主档案注册 BusinessResources")
    }
    fn services(&self) -> services::Services<'_> {
        services::Services { state: self }
    }
}

impl<'a> WebApiApplicationAdapter<'a> {
    /// 显式同步当前宿主的权限路由
    pub async fn sync_permission_routes(&self) -> Result<bool, AppError> {
        let routes = self
            .state
            .permission_routes
            .iter()
            .map(|item| PermissionRouteSyncItem {
                // 权限表保存 Controller/Action 模板，HTTP 路径前导斜杠不属于权限键。
                route: item.route.trim_start_matches('/'),
                remark: item.remark,
            })
            .collect::<Vec<_>>();

        self.state
            .services()
            .permission_route()?
            .sync_routes(&self.state.settings.permission_module, &routes)
            .await?;

        Ok(true)
    }
}

impl<'a> WebApiApplicationAdapter<'a> {
    fn write_db(&self) -> &'a sea_orm::DatabaseConnection {
        self.state.business_resources().business().write()
    }

    fn file_service(&self) -> FileService<'a> {
        FileService::new(
            self.write_db(),
            &self.state.id_generator,
            self.state
                .resources
                .get::<resources::FileStorageResource>()
                .expect("文件相关能力必须在启动前验证资源")
                .0
                .as_deref(),
            &self.state.http_client_factory,
            &self.state.settings.file.root_path,
            &self.state.settings.file.public_base_url,
        )
    }
    pub fn file(&self) -> Box<dyn application_interface::services::file::FileService + 'a> {
        Box::new(self.file_service())
    }
}

generate_direct_service_factory! {
    impl_generics = <'a>;
    factory = WebApiApplicationAdapter<'a>;
    (
        self.write_db(),
        &self.state.id_generator,
        Some(self.state.cache.as_ref()),
        self.state.distributed_lock.as_ref(),
        &self.state.http_client_factory,
        &self.state.settings.jwt.issuer,
        &self.state.settings.jwt.audience,
        self.state.settings.jwt.expiry_seconds,
        &self.state.jwt_codec,
        self.state.settings.rsa.as_ref()
            .filter(|settings| settings.public_key.is_some() || settings.private_key.is_some())
            .map(|settings| settings.public_key.as_deref())
    ) {
        authorize: AuthorizeService<'a> => dyn application_interface::services::authorize::AuthorizeService + 'a
    }
    (
        self.state.business_resources().business().read(),
        self.state.cache.as_ref()
    ) {
        base: BaseService<'a> => dyn application_interface::services::base::BaseService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator,
        &self.state.event_publisher
    ) {
        task_center: TaskCenterService<'a> => dyn application_interface::services::task_center::TaskCenterService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator
    ) {
        permission_route: PermissionRouteService<'a> => dyn application_interface::services::permission_route::PermissionRouteService + 'a
    }
    (
        &self.state.resources.get::<resources::LogQueryResource>()
            .expect("日志能力启动前必须验证 LogQueryResource").0
    ) {
        log_manage: LogManageService<'a> => dyn application_interface::services::log::LogManageService + 'a,
        task_logs: application_service::task_center::log_service::TaskExecutionLogService<'a> => dyn application_interface::services::task_log::TaskExecutionLogService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator,
        self.state.distributed_lock.as_ref()
    ) {
        app_setting: AppSettingService<'a> => dyn application_interface::services::app_setting::AppSettingService + 'a
    }
    (
        self.write_db(),
        self.state.cache.as_ref(),
        self.state.distributed_lock.as_ref(),
        &self.state.http_client_factory
    ) {
        pay: PayService<'a> => dyn application_interface::services::pay::PayService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator,
        self.state.distributed_lock.as_ref()
    ) {
        role: RoleService<'a> => dyn application_interface::services::role::RoleService + 'a
    }
    (
        UserService::new(self.write_db(), &self.state.id_generator),
        self.write_db(),
        Some(self.state.cache.as_ref()),
        self.state.distributed_lock.as_ref(),
        RegionWebApiService::new(RegionService::new(self.write_db()), Some(self.state.cache.as_ref()))
    ) {
        user_webapi: UserWebApiService<'a> => dyn application_interface::services::user::UserService + 'a
    }
    (
        ArticleService::new(self.write_db(), &self.state.id_generator),
        self.write_db(),
        Some(self.state.cache.as_ref()),
        self.state.distributed_lock.as_ref(),
        Some(self.file_service())
    ) {
        article_webapi: ArticleWebApiService<'a> => dyn application_interface::services::article::ArticleService + 'a
    }
    (
        LinkService::new(self.write_db(), &self.state.id_generator),
        Some(self.state.cache.as_ref())
    ) {
        link_webapi: LinkWebApiService<'a> => dyn application_interface::services::link::LinkService + 'a
    }
    (
        SiteService::new(self.write_db(), &self.state.id_generator)
    ) {
        site_webapi: SiteWebApiService<'a> => dyn application_interface::services::site::SiteService + 'a
    }
}

#[cfg(feature = "llm")]
generate_direct_service_factory! {
    impl_generics = <'a>;
    factory = WebApiApplicationAdapter<'a>;
    (
        self.write_db(),
        &self.state.id_generator,
        self.state.distributed_lock.as_ref(),
        self.state.resources.get::<llm_resources::LlmClientFactoryResource>()
            .expect("LLM 调用能力必须在启动前验证客户端工厂").0.as_ref(),
        self.state.resources.get::<llm_resources::LlmModelConfigResource>()
            .expect("LLM 调用能力必须在启动前验证配置解析器").0.as_ref()
    ) {
        llm_app: application_service_llm::llm::app_service::LlmAppService<'a> => dyn application_interface::services::llm_app::LlmAppService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator,
        self.state.resources.get::<llm_resources::LlmClientFactoryResource>()
            .expect("LLM 调用能力必须在启动前验证客户端工厂").0.as_ref(),
        self.state.resources.get::<llm_resources::LlmModelConfigResource>()
            .expect("LLM 调用能力必须在启动前验证配置解析器").0.as_ref()
    ) {
        llm_invoke: application_service_llm::llm::invoke_service::LlmInvokeService<'a> => dyn application_interface::services::llm_invoke::LlmInvokeService + 'a
    }
    (
        self.write_db(),
        &self.state.id_generator,
        self.state.distributed_lock.as_ref()
    ) {
        llm_model: application_service_llm::llm::model_service::LlmModelService<'a> => dyn application_interface::services::llm_model::LlmModelService + 'a
    }
    (
        self.state.business_resources().business().read()
    ) {
        llm_conversation_manage: application_service_llm::llm::conversation_manage_service::LlmConversationManageService<'a> => dyn application_interface::services::llm_conversation::LlmConversationManageService + 'a
    }
}

/// 管理端与客户端显式选择的业务策略；公共宿主不选择具体应用服务。
pub fn application() -> Arc<dyn WebApiApplication> {
    Arc::new(BusinessWebApiApplication)
}
struct BusinessWebApiApplication;
#[async_trait]
impl WebApiApplication for BusinessWebApiApplication {
    fn validate_resources(
        &self,
        resources: &webapi_core::host::resources::WebApiResources,
    ) -> Result<(), String> {
        services::require::<services::Authorize>(resources)?;
        services::require::<services::PermissionRoute>(resources)?;
        resources
            .get::<BusinessResources>()?
            .modules
            .get::<repository::BusinessModule>()?;
        Ok(())
    }
    async fn try_renew_token(
        &self,
        state: &AppState,
        user_id: i64,
        token_id: i64,
        nbf: i64,
        exp: i64,
    ) -> Result<Option<String>, AppError> {
        state
            .services()
            .authorize()?
            .try_renew_token(user_id, token_id, nbf, exp)
            .await
    }
    async fn check_permission(
        &self,
        state: &AppState,
        current_user: CurrentUser,
        module: &str,
        route: &str,
        allow_unbound: bool,
    ) -> Result<bool, AppError> {
        state
            .services()
            .authorize()?
            .check_function_authorize(
                current_user,
                module,
                route.trim_start_matches('/'),
                allow_unbound,
            )
            .await
    }
    async fn sync_permission_routes(&self, state: &AppState) -> Result<bool, AppError> {
        WebApiApplicationAdapter::new(state)
            .sync_permission_routes()
            .await
    }
}
