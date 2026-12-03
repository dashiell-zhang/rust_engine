use application_interface::services::TaskServiceFactory;
use std::sync::Arc;
use task_service_core::features::TaskServiceFeatureContext;

/// 此处是任务宿主选择具体应用服务的唯一装配点。
pub fn business_services(context: &TaskServiceFeatureContext) -> Arc<dyn TaskServiceFactory> {
    let database = context
        .modules
        .get::<repository::BusinessModule>()
        .expect("内置任务必须注册 BusinessModule")
        .clone();
    Arc::new(BusinessTaskServices {
        cache: context.cache.clone(),
        message: context
            .resources
            .get::<crate::host_support::MessageResources>()
            .expect("内置消息任务必须注册 MessageResources")
            .clone(),
        database,
    })
}
struct BusinessTaskServices {
    cache: Arc<dyn distributed_cache::DistributedCache>,
    message: crate::host_support::MessageResources,
    database: repository_core::module::ModuleDatabase<repository::BusinessModule>,
}
#[async_trait::async_trait]
impl TaskServiceFactory for BusinessTaskServices {
    async fn can_send_sms(
        &self,
        sms: &application_model::message::models::SendSmsDto,
    ) -> Result<bool, common::app_error::AppError> {
        application_service::authorize::service::can_send_sms(self.cache.as_ref(), sms).await
    }

    fn message(&self) -> Box<dyn application_interface::services::message::MessageService + '_> {
        Box::new(application_service::message::service::MessageService::new(
            self.database.write(),
            self.message.content_root.as_path(),
            self.message.file_storage.as_deref(),
            Some(self.message.email_sender.as_ref()),
        ))
    }
    fn sms(&self) -> Box<dyn application_interface::services::sms::SmsService + '_> {
        Box::new(
            application_service_sms::sms::send_service::SendSmsService::new(
                self.message.sms_sender.as_ref(),
            ),
        )
    }
}
