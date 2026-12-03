use application_model::message::models::SendEmailDto;
use common::{app_error::AppError, download_directory::DownloadDirectory};
use email::AppEmailSender;
use email::{SendEmailAttachment, SendEmailRequest};
use file_storage::AppFileStorage;
use repository::{extensions::SoftDeleteEntityExt, file};
use sea_orm::DatabaseConnection;
use sea_orm::{ColumnTrait, QueryFilter, QuerySelect};
use std::collections::{HashMap, HashSet};

/// 邮件用例；附件按记录路径相对于宿主内容目录解析。
pub struct MessageService<'a> {
    db: &'a DatabaseConnection,
    root_path: &'a std::path::Path,
    file_storage: Option<&'a dyn AppFileStorage>,
    email_sender: Option<&'a dyn AppEmailSender>,
}

impl<'a> MessageService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        root_path: &'a std::path::Path,
        file_storage: Option<&'a dyn AppFileStorage>,
        email_sender: Option<&'a dyn AppEmailSender>,
    ) -> Self {
        Self {
            db,
            root_path,
            file_storage,
            email_sender,
        }
    }

    /// 云附件在发送期间保留，发送结束或取消时释放。
    pub async fn send_email(&self, dto: SendEmailDto) -> Result<(), AppError> {
        let (attachments, _downloads) = self
            .resolve_attachment_files(dto.file_id_list.as_deref())
            .await?;
        let to_addresses = dto
            .to_addresses
            .ok_or_else(|| AppError::internal("邮件收件人列表为空"))?
            .into_iter()
            .map(|address| address.ok_or_else(|| AppError::internal("邮件收件人地址为空")))
            .collect::<Result<Vec<_>, _>>()?;
        self.email_sender
            .ok_or_else(|| AppError::internal("邮件发送器未配置"))?
            .send_email(SendEmailRequest {
                to_addresses,
                subject: dto.subject.unwrap_or_default(),
                body: dto.body.unwrap_or_default(),
                is_body_html: dto.is_body_html,
                from_display_name: dto.from_display_name,
                attachments,
            })
            .await
    }

    async fn resolve_attachment_files(
        &self,
        file_ids: Option<&[i64]>,
    ) -> Result<(Vec<SendEmailAttachment>, Option<DownloadDirectory>), AppError> {
        let Some(file_ids) = file_ids else {
            return Ok((Vec::new(), None));
        };
        let records = file::Entity::find_active()
            .filter(file::Column::Id.is_in(file_ids.iter().copied()))
            .select_only()
            .column(file::Column::Id)
            .column(file::Column::Name)
            .column(file::Column::Path)
            .into_tuple::<(i64, String, String)>()
            .all(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询附件记录失败: {error}")))?;
        let records = records
            .into_iter()
            .map(|(id, name, path)| (id, (name, path)))
            .collect::<HashMap<_, _>>();
        let mut attachments = Vec::with_capacity(file_ids.len());
        let mut paths = HashSet::new();
        let mut downloads: Option<DownloadDirectory> = None;
        for file_id in file_ids {
            let (name, path) = records
                .get(file_id)
                .ok_or_else(|| AppError::internal(format!("附件记录不存在或已删除 [{file_id}]")))?;
            if !paths.insert(path) {
                return Err(AppError::internal("邮件附件路径重复"));
            }
            let local_path = if let Some(storage) = self.file_storage {
                let dir = match &downloads {
                    Some(dir) => dir,
                    None => downloads.insert(DownloadDirectory::create().map_err(|error| {
                        AppError::internal(format!("创建附件目录失败: {error}"))
                    })?),
                };
                let local_path = dir.path().join(file_id.to_string());
                let target = local_path
                    .to_str()
                    .ok_or_else(|| AppError::internal("附件本地路径非法"))?;
                if !storage.file_download(path, target).await? {
                    tracing::error!(target: "message.email.attachment", file_id, "文件下载失败");
                    return Err(AppError::internal(format!("{file_id}文件下载失败")));
                }
                local_path
            } else {
                self.root_path.join(path)
            };
            let local_path_text = local_path
                .to_str()
                .ok_or_else(|| AppError::internal("附件本地路径非法"))?
                .to_owned();
            attachments.push(SendEmailAttachment::LocalFile {
                name: name.clone(),
                path: local_path_text,
            });
        }
        Ok((attachments, downloads))
    }
}
