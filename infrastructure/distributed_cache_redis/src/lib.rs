mod hash;
pub use hash::RedisHashCache;

use async_trait::async_trait;
use distributed_cache::options::{CacheMetadata, duration_to_u64_ms, validate_key};
use distributed_cache::{CacheEntryOptions, CacheError, DistributedCache, DistributedCacheEntry};
use redis::aio::ConnectionManager;
use std::time::SystemTime;

// 数据和元数据由同一事务写入。只有期限策略仍与读取时一致才能清理或续期。
const UPDATE_READ_EXPIRY: &str = r#"
if redis.call('GET', KEYS[2]) ~= ARGV[1] or redis.call('EXISTS', KEYS[1]) == 0 then
    return 0
end
if not ARGV[2] then
    redis.call('DEL', KEYS[1], KEYS[2])
else
    redis.call('SET', KEYS[2], ARGV[2], 'PX', ARGV[3])
    redis.call('PEXPIRE', KEYS[1], ARGV[3])
end
return 1
"#;

/// 基于 Redis 的分布式缓存实现
///
/// 使用两个 Key 保存缓存内容与元数据
/// - `{prefix}:{key}:data` 原始字节值
/// - `{prefix}:{key}:meta` JSON 元数据，记录到期时间和滑动过期时长
///
/// 这样既能直接保存二进制值，也能在读取时支持滑动过期续期
pub struct RedisCache {
    /// Redis 连接管理器
    conn_mgr: ConnectionManager,

    /// Key 前缀
    prefix: String,
}

impl RedisCache {
    /// 创建 Redis 缓存实例
    pub async fn new(connection_str: &str, prefix: &str) -> Result<Self, CacheError> {
        let conn_mgr = connect(connection_str).await?;

        Ok(Self {
            conn_mgr,
            prefix: prefix.to_string(),
        })
    }

    /// 构造缓存数据 Key
    fn data_key(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            format!("{key}:data")
        } else {
            format!("{}:{key}:data", self.prefix)
        }
    }

    /// 构造缓存元数据 Key
    fn meta_key(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            format!("{key}:meta")
        } else {
            format!("{}:{key}:meta", self.prefix)
        }
    }

    /// 删除数据和元数据 Key
    async fn delete_pair(&self, key: &str) -> Result<(), CacheError> {
        let mut conn = self.conn_mgr.clone();
        redis::pipe()
            .atomic()
            .cmd("DEL")
            .arg(self.data_key(key))
            .arg(self.meta_key(key))
            .query_async::<()>(&mut conn)
            .await
            .map_err(|error| CacheError::InternalError(error.to_string()))?;

        Ok(())
    }
}

#[async_trait]
impl DistributedCache for RedisCache {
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
            self.delete_pair(key).await?;
            return Ok(());
        }

        let data_key = self.data_key(key);
        let meta_key = self.meta_key(key);
        let meta_json = serde_json::to_vec(&metadata)?;
        let ttl_ms = metadata
            .remaining_ttl(now)
            .map(|ttl| duration_to_u64_ms(ttl, "缓存 TTL 超出支持范围"))
            .transpose()?;
        let mut conn = self.conn_mgr.clone();
        let mut pipe = redis::pipe();

        pipe.atomic()
            .cmd("SET")
            .arg(&data_key)
            .arg(value)
            .ignore()
            .cmd("SET")
            .arg(&meta_key)
            .arg(meta_json)
            .ignore();

        if let Some(ttl_ms) = ttl_ms {
            pipe.cmd("PEXPIRE").arg(&data_key).arg(ttl_ms).ignore();
            pipe.cmd("PEXPIRE").arg(&meta_key).arg(ttl_ms).ignore();
        }

        pipe.query_async::<()>(&mut conn)
            .await
            .map_err(|error| CacheError::InternalError(error.to_string()))?;

        Ok(())
    }

    /// 获取包含元数据的字节缓存
    async fn get_entry(&self, key: &str) -> Result<Option<DistributedCacheEntry>, CacheError> {
        validate_key(key)?;

        let data_key = self.data_key(key);
        let meta_key = self.meta_key(key);
        let mut conn = self.conn_mgr.clone();

        let (value, raw): (Option<Vec<u8>>, Option<Vec<u8>>) = redis::pipe()
            .atomic()
            .get(&data_key)
            .get(&meta_key)
            .query_async(&mut conn)
            .await
            .map_err(redis_error)?;
        let Some(value) = value else {
            return Ok(None);
        };
        let Some(raw) = raw else {
            return Ok(Some(DistributedCacheEntry {
                value,
                metadata: CacheMetadata::default(),
            }));
        };
        let mut metadata: CacheMetadata = serde_json::from_slice(&raw)?;
        let now = SystemTime::now();
        let script = redis::Script::new(UPDATE_READ_EXPIRY);
        let mut update = script.prepare_invoke();
        update.key(data_key).key(meta_key).arg(&raw);
        if metadata.is_expired(now) {
            update
                .invoke_async::<bool>(&mut conn)
                .await
                .map_err(redis_error)?;
            return Ok(None);
        }
        if let Some(ttl) = metadata.refresh_sliding(now)? {
            update
                .arg(serde_json::to_vec(&metadata)?)
                .arg(duration_to_u64_ms(ttl, "缓存 TTL 超出支持范围")?);
            if !update
                .invoke_async::<bool>(&mut conn)
                .await
                .map_err(redis_error)?
            {
                metadata = serde_json::from_slice(&raw)?;
            }
        }

        Ok(Some(DistributedCacheEntry { value, metadata }))
    }

    /// 删除缓存
    async fn remove(&self, key: &str) -> Result<(), CacheError> {
        validate_key(key)?;
        self.delete_pair(key).await
    }
}

async fn connect(connection_str: &str) -> Result<ConnectionManager, CacheError> {
    let client = redis::Client::open(connection_str).map_err(redis_error)?;
    ConnectionManager::new(client).await.map_err(redis_error)
}

fn redis_error(error: redis::RedisError) -> CacheError {
    CacheError::InternalError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要专用测试 Redis，设置 TEST_REDIS_URL 后运行"]
    fn stale_reader_preserves_replacement_and_ttl() {
        use redis::Commands;
        let url = std::env::var("TEST_REDIS_URL").unwrap();
        let mut conn = redis::Client::open(url).unwrap().get_connection().unwrap();
        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let data = format!("test:cache:{id}:data");
        let meta = format!("test:cache:{id}:meta");
        let _: () = redis::pipe()
            .atomic()
            .set(&data, "replacement")
            .set(&meta, "new-policy")
            .query(&mut conn)
            .unwrap();
        let script = redis::Script::new(UPDATE_READ_EXPIRY);
        for refresh in [false, true] {
            let mut op = script.prepare_invoke();
            op.key(&data).key(&meta).arg("old-policy");
            if refresh {
                op.arg("stale-refresh").arg(1000);
            }
            assert!(!op.invoke::<bool>(&mut conn).unwrap());
            assert_eq!(conn.get::<_, String>(&data).unwrap(), "replacement");
            assert_eq!(conn.get::<_, String>(&meta).unwrap(), "new-policy");
            assert_eq!(conn.pttl::<_, i64>(&data).unwrap(), -1);
        }
        assert!(
            script
                .key(&data)
                .key(&meta)
                .arg("new-policy")
                .arg("fresh-policy")
                .arg(30000)
                .invoke::<bool>(&mut conn)
                .unwrap()
        );
        assert!((1..=30000).contains(&conn.pttl::<_, i64>(&meta).unwrap()));
        assert!(
            script
                .key(&data)
                .key(&meta)
                .arg("fresh-policy")
                .invoke::<bool>(&mut conn)
                .unwrap()
        );
        assert!(!conn.exists::<_, bool>(&data).unwrap());
        assert!(!conn.exists::<_, bool>(&meta).unwrap());
    }
}
