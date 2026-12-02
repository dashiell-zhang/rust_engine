//! 短信网关的注入接口。模板数据来自业务用例；网关应在平台确认受理后才返回成功。
//! 发送任务通过调用者传播错误，由队列统一决定下一次尝试。
//!
//! ```
//! use sms::{AppSmsSender, SendSmsRequest};
//! use common::app_error::AppError;
//!
//! async fn submit(sender: &dyn AppSmsSender, request: SendSmsRequest) -> Result<(), AppError> {
//!     sender.send_sms(request).await
//! }
//! ```

use async_trait::async_trait;
use common::app_error::AppError;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// 短信发送请求
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendSmsRequest {
    /// 接收手机号
    pub phone: Option<String>,

    /// 短信签名
    pub sign_name: Option<String>,

    /// 模板编号
    pub template_code: Option<String>,

    /// 模板参数
    pub template_params: Option<IndexMap<String, Option<String>>>,
}

/// 通用短信发送契约
#[async_trait]
pub trait AppSmsSender: Send + Sync {
    /// 发送短信；仅在提供商确认受理后成功返回。
    async fn send_sms(&self, request: SendSmsRequest) -> Result<(), AppError>;
}
