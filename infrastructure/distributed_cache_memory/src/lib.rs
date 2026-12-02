//! 进程内缓存后端，适合单实例服务和开发环境。在宿主创建实例并传给业务用例。
//!
//! ```
//! use distributed_cache::{CacheEntryOptions, CacheError, DistributedCache};
//! use distributed_cache_memory::InMemoryCache;
//!
//! async fn store_locale(cache: &InMemoryCache) -> Result<(), CacheError> {
//!     cache.set_bytes("locale", b"zh-CN".to_vec(), CacheEntryOptions::default()).await?;
//!     assert_eq!(cache.get_bytes("locale").await?, Some(b"zh-CN".to_vec()));
//!     Ok(())
//! }
//! ```

use async_trait::async_trait;
use dashmap::DashMap;
use distributed_cache::options::{CacheMetadata, validate_key};
use distributed_cache::{CacheEntryOptions, CacheError, DistributedCache, DistributedCacheEntry};
use std::sync::Arc;
use std::time::SystemTime;

/// 内存缓存记录
#[derive(Clone)]
struct CacheRecord {
    /// 缓存值
    value: Vec<u8>,

    /// 缓存元数据
    metadata: CacheMetadata,
}

/// 基于进程内内存的分布式缓存实现
///
/// 内部使用 `DashMap` 存储缓存记录，支持并发读写
/// 不支持跨进程共享，仅适用于单进程场景
pub struct InMemoryCache {
    /// 缓存记录表
    records: Arc<DashMap<String, CacheRecord>>,
}

impl InMemoryCache {
    /// 创建新的内存缓存实例
    pub fn new() -> Self {
        Self {
            records: Arc::new(DashMap::new()),
        }
    }
}

impl Default for InMemoryCache {
    /// 创建默认内存缓存实例
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl DistributedCache for InMemoryCache {
    /// 设置字节缓存
    async fn set_bytes(
        &self,
        key: &str,
        value: Vec<u8>,
        options: CacheEntryOptions,
    ) -> Result<(), CacheError> {
        validate_key(key)?;

        let now = SystemTime::now();
        let metadata = options.to_metadata(now)?;

        if metadata.is_expired(now) {
            self.records.remove(key);
            return Ok(());
        }

        self.records
            .insert(key.to_string(), CacheRecord { value, metadata });
        Ok(())
    }

    /// 获取包含元数据的字节缓存
    async fn get_entry(&self, key: &str) -> Result<Option<DistributedCacheEntry>, CacheError> {
        validate_key(key)?;

        let now = SystemTime::now();
        let Some(mut record) = self.records.get_mut(key) else {
            return Ok(None);
        };

        if record.metadata.is_expired(now) {
            drop(record);
            self.records.remove(key);
            return Ok(None);
        }

        record.metadata.refresh_sliding(now)?;
        Ok(Some(DistributedCacheEntry {
            value: record.value.clone(),
            metadata: record.metadata.clone(),
        }))
    }

    /// 删除缓存
    async fn remove(&self, key: &str) -> Result<(), CacheError> {
        validate_key(key)?;
        self.records.remove(key);
        Ok(())
    }
}
