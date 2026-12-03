use common::img_helper;
use common::io_helper::{self, TemporaryFileGuard};
use file_storage::AppFileStorage;
use http_client::HttpClientFactory;
use identifier_generator::IdentifierGenerator;
use repository::extensions::SoftDeleteQueryExt;
use repository_core::versioned::VersionedActiveModel;
use sea_orm::DatabaseConnection;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use application_interface::error::AppError;
use application_model::shared::current_user::CurrentUser;
use chrono::{TimeDelta, Utc};
use common::io_helper::file_length_to_string;
use repository::file;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, DerivePartialModel, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect,
};
use serde_json::json;
use tokio::fs;

use super::models::{
    FileContentDto, FileInfoDto, FileLocalContentDto, ImageFileContentDto, RemoteUploadFileDto,
    UploadFileDto,
};
use crate::write_support::{
    apply_soft_delete_audit_fields, build_create_audit_fields,
    write_data_update_log_with_connection,
};

#[derive(DerivePartialModel)]
#[sea_orm(entity = "file::Entity")]
struct FileListRow {
    id: i64,
    table_id: Option<i64>,
    name: String,
    length: i64,
    path: String,
    sign: String,
    is_public_read: bool,
}

/// 文件应用服务
pub struct FileService<'a> {
    db: &'a DatabaseConnection,
    id_generator: &'a IdentifierGenerator,
    file_storage: Option<&'a dyn AppFileStorage>,
    http_client_factory: &'a HttpClientFactory,
    root_path: &'a str,
    public_base_url: &'a str,
}

impl<'a> FileService<'a> {
    /// 创建文件应用服务
    pub fn new(
        db: &'a DatabaseConnection,
        id_generator: &'a IdentifierGenerator,
        file_storage: Option<&'a dyn AppFileStorage>,
        http_client_factory: &'a HttpClientFactory,
        root_path: &'a str,
        public_base_url: &'a str,
    ) -> Self {
        Self {
            db,
            id_generator,
            file_storage,
            http_client_factory,
            root_path,
            public_base_url,
        }
    }

    /// 上传文件
    ///
    /// 先保存到本地目录，再按需上传到云存储并写入文件记录
    pub async fn upload_file(
        &self,
        dto: UploadFileDto,
        current_user: &CurrentUser,
    ) -> Result<String, AppError> {
        validate_upload_file(&dto)?;

        let mut dto = dto;
        if dto.key == Some(0) {
            dto.key = None;
        }

        let utc_now = Utc::now();
        let base_path = format!(
            "uploads/{}/{}/{}",
            utc_now.format("%Y"),
            utc_now.format("%m"),
            utc_now.format("%d")
        );
        let folder_path = Path::new(self.root_path).join(&base_path);

        fs::create_dir_all(&folder_path)
            .await
            .map_err(|error| AppError::internal(format!("创建文件目录失败: {error}")))?;

        let file_id = self
            .id_generator
            .get_id()
            .await
            .map_err(|error| AppError::internal(format!("生成文件主键失败: {error}")))?;
        let extension = io_helper::file_extension(&dto.file_name).to_lowercase();
        let storage_file_name = format!("{file_id}{extension}");
        let file_path = folder_path.join(&storage_file_name);

        let mut staging_file = move_file(&dto.temp_file_path, &file_path).await?;
        if self.file_storage.is_none() {
            staging_file.preserve();
        }

        let file_length = fs::metadata(&file_path)
            .await
            .map_err(|error| AppError::internal(format!("读取文件信息失败: {error}")))?
            .len() as i64;

        if let Some(file_storage) = self.file_storage {
            let is_success = file_storage
                .file_upload(
                    file_path
                        .to_str()
                        .ok_or_else(|| AppError::internal("本地文件路径非法"))?,
                    &base_path,
                    dto.is_public_read,
                    Some(&dto.file_name),
                )
                .await?;

            if !is_success {
                return Err(AppError::bad_request("文件上传失败"));
            }
        }
        drop(staging_file);

        // 存储对象名与文件记录分别发号，保持独立身份。
        let file_id = self
            .id_generator
            .get_id()
            .await
            .map_err(|error| AppError::internal(format!("生成文件记录主键失败: {error}")))?;
        let audit_fields = build_create_audit_fields(current_user);
        let normalized_sign = dto.sign.clone();
        let relative_path = format!("{base_path}/{storage_file_name}").replace('\\', "/");

        let inserted = file::ActiveModel {
            row_version: Default::default(),
            id: Set(file_id),
            name: Set(dto.file_name.clone()),
            path: Set(relative_path.clone()),
            table: Set(dto.business.clone()),
            table_id: Set(dto.key),
            sign: Set(normalized_sign.clone()),
            sort: Set(0),
            create_time: Set(audit_fields.create_time),
            delete_time: Set(audit_fields.delete_time),
            create_user_id: Set(audit_fields.create_user_id),
            delete_user_id: Set(audit_fields.delete_user_id),
            length: Set(file_length),
            is_public_read: Set(dto.is_public_read),
        }
        .insert_versioned(self.db)
        .await;
        if let Err(error) = inserted {
            if self.file_storage.is_none()
                && metadata_rejected(&error)
                && let Err(cleanup) = fs::remove_file(&file_path).await
            {
                tracing::warn!(path = %file_path.display(), %cleanup, "上传元数据被拒绝，清理本次文件失败");
            }
            return Err(AppError::internal(format!("写入文件记录失败: {error}")));
        }

        write_data_update_log_with_connection(
            self.db,
            self.id_generator,
            "File",
            file_id,
            "create",
            None,
            Some(json!({
                "id": file_id,
                "name": dto.file_name.trim(),
                "path": relative_path,
                "table": dto.business.trim(),
                "table_id": dto.key,
                "sign": normalized_sign,
                "length": file_length,
                "is_public_read": dto.is_public_read,
            })),
            Some(current_user),
        )
        .await?;

        Ok(file_id.to_string())
    }

    /// 获取文件列表
    pub async fn get_file_list(
        &self,
        business: String,
        sign: Option<String>,
        key: Option<i64>,
        is_get_url: bool,
    ) -> Result<Vec<FileInfoDto>, AppError> {
        validate_business(&business)?;

        let query = file_list_query(&business, sign.as_deref());
        let query = match key {
            Some(key) => query.filter(file::Column::TableId.eq(key)),
            None => query.filter(file::Column::TableId.is_null()),
        };

        query
            .into_partial_model::<FileListRow>()
            .all(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询文件列表失败: {error}")))?
            .into_iter()
            .map(|row| self.file_list_item(row, is_get_url))
            .collect()
    }

    /// 按业务记录批量加载文件，保留每组的排序和原有 URL 规则。
    pub(crate) async fn get_file_lists(
        &self,
        business: &str,
        sign: &str,
        keys: &[i64],
    ) -> Result<HashMap<i64, Vec<FileInfoDto>>, AppError> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        validate_business(business)?;
        let rows = file_list_query(business, Some(sign))
            .filter(file::Column::TableId.is_in(keys.iter().copied()))
            .into_partial_model::<FileListRow>()
            .all(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询文件列表失败: {error}")))?;

        let mut groups: HashMap<i64, Vec<FileInfoDto>> = HashMap::new();
        for row in rows {
            if let Some(key) = row.table_id {
                groups
                    .entry(key)
                    .or_default()
                    .push(self.file_list_item(row, true)?);
            }
        }
        Ok(groups)
    }

    fn file_list_item(&self, row: FileListRow, is_get_url: bool) -> Result<FileInfoDto, AppError> {
        let url = is_get_url
            .then(|| self.file_url_for_path(&row.path, row.is_public_read, false))
            .transpose()?;
        Ok(FileInfoDto {
            id: row.id.to_string(),
            name: row.name,
            length: row.length,
            length_text: file_length_to_string(row.length as u64),
            path: row.path,
            sign: row.sign,
            url,
        })
    }

    /// 获取文件公开相对路径
    pub async fn get_file_relative_path(&self, file_id: i64) -> Result<String, AppError> {
        let model = self.get_file_model(file_id).await?;
        Ok(format!("/{}", model.path.trim_start_matches('/')))
    }

    /// 将上传批次文件绑定到正式业务记录
    pub async fn sync_cover_files(
        &self,
        business: &str,
        upload_key: i64,
        business_id: i64,
        removed_cover_file_ids: &[i64],
        current_user: &CurrentUser,
    ) -> Result<u64, AppError> {
        let tx = crate::write_support::begin_transaction(self.db).await?;
        let affected = self
            .sync_cover_files_with_connection(
                &tx,
                business,
                upload_key,
                business_id,
                removed_cover_file_ids,
                current_user,
            )
            .await?;
        tx.commit()
            .await
            .map_err(repository_core::versioned::write_error)?;
        Ok(affected)
    }

    /// 使用指定连接将上传批次文件绑定到正式业务记录
    pub(crate) async fn sync_cover_files_with_connection<C>(
        &self,
        db: &C,
        business: &str,
        upload_key: i64,
        business_id: i64,
        removed_cover_file_ids: &[i64],
        current_user: &CurrentUser,
    ) -> Result<u64, AppError>
    where
        C: ConnectionTrait,
    {
        validate_business(business)?;

        if business_id <= 0 {
            return Err(AppError::bad_request("无效的 businessId"));
        }

        let models = file::Entity::find()
            .not_deleted(file::Column::DeleteTime)
            .filter(file::Column::Table.eq(business.trim()))
            .filter(file::Column::Sign.eq("cover"))
            .filter(
                Condition::any()
                    .add_option((upload_key != business_id).then(|| {
                        Condition::all()
                            .add(file::Column::TableId.eq(upload_key))
                            .add(file::Column::CreateUserId.eq(current_user.user_id))
                    }))
                    .add(
                        Condition::all()
                            .add(file::Column::TableId.eq(business_id))
                            .add(file::Column::Id.is_in(removed_cover_file_ids.iter().copied())),
                    ),
            )
            .order_by_asc(file::Column::Id)
            .all(db)
            .await
            .map_err(|error| AppError::internal(format!("查询待绑定文件失败: {error}")))?;

        let mut affected = 0;

        for model in models {
            let removed = model.table_id == Some(business_id);
            let mut active = model.into_active_model();
            if removed {
                apply_soft_delete_audit_fields(
                    &mut active.delete_time,
                    &mut active.delete_user_id,
                    current_user,
                );
            } else {
                active.table_id = Set(Some(business_id));
            }
            active
                .update_versioned(db)
                .await
                .map_err(|error| AppError::internal(format!("绑定文件失败: {error}")))?;
            affected += 1;
        }

        Ok(affected)
    }

    /// 根据正文实际引用同步文章正文文件
    pub async fn sync_content_files(
        &self,
        business: &str,
        upload_key: i64,
        business_id: i64,
        referenced_file_ids: &[i64],
        current_user: &CurrentUser,
    ) -> Result<u64, AppError> {
        let tx = crate::write_support::begin_transaction(self.db).await?;
        let affected = self
            .sync_content_files_with_connection(
                &tx,
                business,
                upload_key,
                business_id,
                referenced_file_ids,
                current_user,
            )
            .await?;
        tx.commit()
            .await
            .map_err(repository_core::versioned::write_error)?;
        Ok(affected)
    }

    /// 使用指定连接根据正文实际引用同步文章正文文件
    pub(crate) async fn sync_content_files_with_connection<C>(
        &self,
        db: &C,
        business: &str,
        upload_key: i64,
        business_id: i64,
        referenced_file_ids: &[i64],
        current_user: &CurrentUser,
    ) -> Result<u64, AppError>
    where
        C: ConnectionTrait,
    {
        validate_business(business)?;

        if business_id <= 0 {
            return Err(AppError::bad_request("无效的 businessId"));
        }

        let distinct_file_ids = referenced_file_ids.iter().copied().collect::<HashSet<_>>();

        if distinct_file_ids.iter().any(|file_id| *file_id <= 0) {
            return Err(AppError::bad_request("正文包含无效或不属于当前文章的文件"));
        }

        let models = file::Entity::find()
            .not_deleted(file::Column::DeleteTime)
            .filter(file::Column::Table.eq(business.trim()))
            .filter(file::Column::Sign.starts_with("content-"))
            .filter(
                Condition::any()
                    .add(file::Column::TableId.eq(business_id))
                    .add(
                        Condition::all()
                            .add(file::Column::TableId.eq(upload_key))
                            .add(file::Column::CreateUserId.eq(current_user.user_id)),
                    ),
            )
            .order_by_asc(file::Column::Id)
            .all(db)
            .await
            .map_err(|error| AppError::internal(format!("查询正文文件失败: {error}")))?;

        let available_file_ids = models.iter().map(|model| model.id).collect::<HashSet<_>>();

        if !distinct_file_ids.is_subset(&available_file_ids) {
            return Err(AppError::bad_request("正文包含无效或不属于当前文章的文件"));
        }

        for model in models {
            let file_id = model.id;
            let table_id = model.table_id;

            if distinct_file_ids.contains(&file_id) {
                if table_id == Some(upload_key) {
                    let mut active = model.into_active_model();
                    active.table_id = Set(Some(business_id));
                    active.update_versioned(db).await.map_err(|error| {
                        AppError::internal(format!("同步正文文件失败: {error}"))
                    })?;
                }
            } else {
                let mut active = model.into_active_model();
                apply_soft_delete_audit_fields(
                    &mut active.delete_time,
                    &mut active.delete_user_id,
                    current_user,
                );
                active
                    .update_versioned(db)
                    .await
                    .map_err(|error| AppError::internal(format!("同步正文文件失败: {error}")))?;
            }
        }

        Ok(distinct_file_ids.len() as u64)
    }

    /// 软删除正式业务记录关联的全部文件
    pub async fn soft_delete_business_files(
        &self,
        business: &str,
        business_id: i64,
        current_user: &CurrentUser,
    ) -> Result<u64, AppError> {
        let tx = crate::write_support::begin_transaction(self.db).await?;
        let affected = self
            .soft_delete_business_files_with_connection(&tx, business, business_id, current_user)
            .await?;
        tx.commit()
            .await
            .map_err(repository_core::versioned::write_error)?;
        Ok(affected)
    }

    /// 使用指定连接软删除正式业务记录关联的全部文件
    pub(crate) async fn soft_delete_business_files_with_connection<C>(
        &self,
        db: &C,
        business: &str,
        business_id: i64,
        current_user: &CurrentUser,
    ) -> Result<u64, AppError>
    where
        C: ConnectionTrait,
    {
        validate_business(business)?;

        if business_id <= 0 {
            return Err(AppError::bad_request("无效的 businessId"));
        }

        let models = file::Entity::find()
            .not_deleted(file::Column::DeleteTime)
            .filter(file::Column::Table.eq(business.trim()))
            .filter(file::Column::TableId.eq(business_id))
            .order_by_asc(file::Column::Id)
            .all(db)
            .await
            .map_err(|error| AppError::internal(format!("查询待删除文件失败: {error}")))?;

        let affected = models.len() as u64;

        for model in models {
            let mut active = model.into_active_model();
            apply_soft_delete_audit_fields(
                &mut active.delete_time,
                &mut active.delete_user_id,
                current_user,
            );
            active
                .update_versioned(db)
                .await
                .map_err(|error| AppError::internal(format!("软删除业务文件失败: {error}")))?;
        }

        Ok(affected)
    }

    /// 获取文件访问地址
    pub async fn get_file_url(&self, file_id: i64, is_inline: bool) -> Result<String, AppError> {
        let (path, is_public_read) = file::Entity::find_by_id(file_id)
            .select_only()
            .columns([file::Column::Path, file::Column::IsPublicRead])
            .into_tuple::<(String, bool)>()
            .one(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询文件失败: {error}")))?
            .ok_or_else(|| AppError::bad_request("通过指定的文件ID未找到任何文件"))?;
        self.file_url_for_path(&path, is_public_read, is_inline)
    }

    fn file_url_for_path(
        &self,
        path: &str,
        is_public_read: bool,
        is_inline: bool,
    ) -> Result<String, AppError> {
        let file_storage = match self.file_storage {
            Some(storage) if !is_public_read => storage,
            _ if self.public_base_url.is_empty() => return Ok(path.to_owned()),
            _ => {
                return Ok(format!(
                    "{}/{}",
                    self.public_base_url.trim_end_matches('/'),
                    path.trim_start_matches('/')
                ));
            }
        };
        file_storage
            .get_file_url(path, TimeDelta::minutes(10), is_inline)?
            .ok_or_else(|| AppError::bad_request("文件临时授权地址获取失败"))
    }

    /// 获取文件内容
    pub async fn get_file_content(
        &self,
        file_id: i64,
        allow_private: bool,
    ) -> Result<FileContentDto, AppError> {
        let local_file = self.get_file_local_content(file_id, allow_private).await?;
        let bytes = fs::read(&local_file.local_path)
            .await
            .map_err(|error| AppError::internal(format!("读取文件失败: {error}")))?;

        Ok(FileContentDto {
            file_name: local_file.file_name,
            path: local_file.path,
            bytes,
        })
    }

    /// 获取文件本地读取信息
    ///
    /// 仅从存储记录中的对象键下载；私有云文件由签名地址提供。
    pub async fn get_file_local_content(
        &self,
        file_id: i64,
        allow_private: bool,
    ) -> Result<FileLocalContentDto, AppError> {
        let model = self.get_file_model(file_id).await?;
        if !model.is_public_read {
            if self.file_storage.is_some() {
                return Err(AppError::bad_request("通过指定的文件ID未找到任何文件"));
            }
            if !allow_private {
                return Err(AppError::unauthorized("当前文件不允许匿名访问"));
            }
        }
        let (local_path, download) = if let Some(storage) = self.file_storage {
            let dir = common::download_directory::DownloadDirectory::create()
                .map_err(|error| AppError::internal(format!("创建下载目录失败: {error}")))?;
            let target = dir.path().join("content");
            if !storage
                .file_download(
                    &model.path,
                    target
                        .to_str()
                        .ok_or_else(|| AppError::internal("下载路径无效"))?,
                )
                .await?
            {
                return Err(AppError::bad_request("文件下载失败"));
            }
            (target, Some(dir))
        } else {
            (Path::new(self.root_path).join(&model.path), None)
        };
        Ok(FileLocalContentDto {
            file_name: model.name,
            path: model.path,
            local_path,
            download,
        })
    }

    /// 获取指定尺寸的图片内容
    pub async fn get_image_content(
        &self,
        file_id: i64,
        width: i32,
        height: i32,
    ) -> Result<ImageFileContentDto, AppError> {
        let file = self.get_file_local_content(file_id, true).await?;
        let resized_png = if width == 0 && height == 0 {
            None
        } else {
            let bytes = fs::read(&file.local_path)
                .await
                .map_err(|error| AppError::internal(format!("读取图片失败: {error}")))?;
            tokio::task::spawn_blocking(move || img_helper::resize_image(&bytes, width, height))
                .await
                .map_err(|error| AppError::internal(format!("图片处理任务失败: {error}")))?
                .map_err(|error| AppError::internal(format!("图片缩放失败: {error}")))?
        };
        Ok(ImageFileContentDto { file, resized_png })
    }

    /// 通过远程地址下载并上传文件
    pub async fn remote_upload_file(
        &self,
        dto: RemoteUploadFileDto,
        current_user: &CurrentUser,
        stopping: &common::cancellation::CancellationToken,
    ) -> Result<String, AppError> {
        let temp_dir = Path::new(self.root_path).join("temps");
        fs::create_dir_all(&temp_dir)
            .await
            .map_err(|error| AppError::internal(format!("创建临时目录失败: {error}")))?;
        let temp_name = format!(
            "{}{}",
            uuid::Uuid::new_v4(),
            io_helper::file_extension(&dto.file_name)
        );
        let factory = self.http_client_factory;
        let path = stopping
            .run_until_cancelled(common::http_client_helper::download_file(
                &factory.streaming_client(),
                &dto.url,
                &temp_dir,
                Some(&temp_name),
                factory.request_timeout(),
            ))
            .await
            .ok_or_else(AppError::cancelled)?
            .map_err(|_| AppError::bad_request("远程文件下载失败"))?;
        let guard = TemporaryFileGuard::new(path);
        self.upload_file(
            UploadFileDto {
                business: dto.business,
                key: dto.key,
                sign: dto.sign,
                is_public_read: dto.is_public_read,
                file_name: dto.file_name,
                temp_file_path: guard.path().to_string_lossy().into_owned(),
            },
            current_user,
        )
        .await
    }

    /// 删除文件
    pub async fn delete_file(&self, id: i64, current_user: &CurrentUser) -> Result<bool, AppError> {
        let model = file::Entity::find_by_id(id)
            .not_deleted(file::Column::DeleteTime)
            .one(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询文件失败: {error}")))?;

        let Some(model) = model else {
            return Ok(false);
        };

        let before_log = json!({
            "id": model.id,
            "name": model.name,
            "path": model.path,
            "table": model.table,
            "table_id": model.table_id,
            "sign": model.sign,
            "length": model.length,
            "is_public_read": model.is_public_read,
        });
        let mut active = model.clone().into_active_model();
        apply_soft_delete_audit_fields(
            &mut active.delete_time,
            &mut active.delete_user_id,
            current_user,
        );

        active
            .update_versioned(self.db)
            .await
            .map_err(|error| AppError::internal(format!("删除文件失败: {error}")))?;

        write_data_update_log_with_connection(
            self.db,
            self.id_generator,
            "File",
            id,
            "delete",
            Some(before_log),
            Some(json!({
                "id": id,
                "delete_user_id": current_user.user_id,
            })),
            Some(current_user),
        )
        .await?;

        Ok(true)
    }

    /// 获取文件记录
    async fn get_file_model(&self, file_id: i64) -> Result<file::Model, AppError> {
        let model = file::Entity::find_by_id(file_id)
            .not_deleted(file::Column::DeleteTime)
            .one(self.db)
            .await
            .map_err(|error| AppError::internal(format!("查询文件失败: {error}")))?;

        model.ok_or_else(|| AppError::bad_request("通过指定的文件ID未找到任何文件"))
    }
}

/// 仅处理数据库明确拒绝的写入，无法确认提交结果时保留文件。
fn metadata_rejected(error: &sea_orm::DbErr) -> bool {
    use sea_orm::{DbErr, RuntimeErr};
    match error {
        DbErr::Exec(RuntimeErr::SqlxError(error)) | DbErr::Query(RuntimeErr::SqlxError(error)) => {
            error
                .as_database_error()
                .and_then(|e| e.code())
                .is_some_and(|code| {
                    matches!(
                        code.as_ref(),
                        "55P03" | "23503" | "23502" | "23514" | "23505"
                    )
                })
        }
        _ => false,
    }
}

/// 不覆盖目标，即使发号冲突，也只允许补偿本次拥有的文件。
async fn move_file(from: &str, to: &Path) -> Result<TemporaryFileGuard, AppError> {
    let from = std::path::PathBuf::from(from);
    let to = to.to_owned();
    tokio::task::spawn_blocking(move || -> std::io::Result<TemporaryFileGuard> {
        let guard = match std::fs::hard_link(&from, &to) {
            Ok(()) => TemporaryFileGuard::new(to),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) => {
                let mut source = std::fs::File::open(&from)?;
                let mut target = std::fs::File::create_new(&to)?;
                let guard = TemporaryFileGuard::new(to);
                let copied = std::io::copy(&mut source, &mut target);
                drop(target);
                copied?;
                guard
            }
        };
        std::fs::remove_file(from)?;
        Ok(guard)
    })
    .await
    .map_err(|error| AppError::internal(format!("移动文件任务失败: {error}")))?
    .map_err(|error| AppError::internal(format!("移动文件失败: {error}")))
}

/// 校验上传文件请求
fn validate_upload_file(dto: &UploadFileDto) -> Result<(), AppError> {
    validate_business(&dto.business)?;

    if dto.temp_file_path.trim().is_empty() {
        return Err(AppError::bad_request("临时文件路径不可以空"));
    }

    Ok(())
}

/// 校验业务领域
fn validate_business(business: &str) -> Result<(), AppError> {
    if business.trim().is_empty() {
        return Err(AppError::bad_request("business 不可以空"));
    }

    Ok(())
}

fn file_list_query(business: &str, sign: Option<&str>) -> sea_orm::Select<file::Entity> {
    let query = file::Entity::find()
        .not_deleted(file::Column::DeleteTime)
        .filter(file::Column::Table.eq(business))
        .order_by_asc(file::Column::Sort)
        .order_by_asc(file::Column::Id);
    match sign {
        Some(sign) => query.filter(file::Column::Sign.eq(sign)),
        None => query,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::identifier_generator::IdentifierGenerator;
    use sea_orm::{ConnectOptions, Database};

    #[tokio::test]
    #[ignore = "需要已迁移的测试 PostgreSQL，设置 TEST_DATABASE_URL 后运行"]
    async fn bulk_file_changes_roll_back_after_second_write_fails() {
        let mut options = ConnectOptions::new(std::env::var("TEST_DATABASE_URL").unwrap());
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared(r#"CREATE TEMP TABLE "StoredFile" (LIKE public."StoredFile", CONSTRAINT rollback_probe CHECK ("Id" <> 2 OR ("TableId" <> 88 AND "DeleteTime" IS NULL)))"#).await.unwrap();
        db.execute_unprepared(r#"INSERT INTO pg_temp."StoredFile" ("Id","Name","Path","Table","TableId","Sign","Sort","CreateTime","CreateUserId","Length","IsPublicRead") SELECT id,'file','path','article',77,'cover',0,now(),1,0,false FROM generate_series(1,2) AS id"#).await.unwrap();
        let generator = IdentifierGenerator::new(1, 1).unwrap();
        let http = http_client::HttpClientFactory::new().unwrap();
        let actor = CurrentUser {
            user_id: 1,
            token_id: None,
        };
        let service = FileService::new(&db, &generator, None, &http, "", "");

        let result = service
            .sync_cover_files("article", 77, 88, &[], &actor)
            .await;
        assert!(result.unwrap_err().message().contains("rollback_probe"));
        let first = file::Entity::find_by_id(1).one(&db).await.unwrap().unwrap();
        assert_eq!(first.table_id, Some(77));
        db.execute_unprepared(r#"UPDATE pg_temp."StoredFile" SET "Sign" = 'content-file'"#)
            .await
            .unwrap();
        let result = service
            .sync_content_files("article", 77, 88, &[1, 2], &actor)
            .await;
        assert!(result.unwrap_err().message().contains("rollback_probe"));
        let first = file::Entity::find_by_id(1).one(&db).await.unwrap().unwrap();
        assert_eq!(first.table_id, Some(77));

        let result = service
            .soft_delete_business_files("article", 77, &actor)
            .await;
        assert!(result.unwrap_err().message().contains("rollback_probe"));
        assert!(
            file::Entity::find_by_id(1)
                .one(&db)
                .await
                .unwrap()
                .is_some()
        );
    }
}
