use application_model::message::models::SendSmsDto;
use async_trait::async_trait;
use common::app_error::AppError;

/// 短信应用用例。
#[async_trait]
pub trait SmsService: Send + Sync {
    /// 按模板发送短信。
    async fn send_sms(&self, message: SendSmsDto) -> Result<(), AppError>;
}
