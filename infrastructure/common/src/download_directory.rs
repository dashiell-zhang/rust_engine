use std::path::Path;

/// 独占目录随请求或任务释放，覆盖提前返回、部分下载和异步取消。
pub struct DownloadDirectory(Option<tempfile::TempDir>);

impl DownloadDirectory {
    pub fn create() -> std::io::Result<Self> {
        tempfile::Builder::new()
            .prefix("rust-engine-download-")
            .tempdir()
            .map(|dir| Self(Some(dir)))
    }

    pub fn path(&self) -> &Path {
        self.0.as_ref().expect("目录在 drop 之前有效").path()
    }
}

impl Drop for DownloadDirectory {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let path = dir.path().to_owned();
            if let Err(error) = dir.close() {
                tracing::warn!(path = %path.display(), %error, "临时下载目录清理失败");
            }
        }
    }
}
