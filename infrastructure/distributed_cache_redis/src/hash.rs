use super::{connect, redis_error};
use async_trait::async_trait;
use distributed_cache::options::{CacheMetadata, system_time_to_unix_ms, validate_key};
use distributed_cache::{CacheEntryOptions, CacheError, DistributedCache, DistributedCacheEntry};
use redis::AsyncCommands;
use std::time::SystemTime;

// .NET DateTime 的纪元为 0001-01-01，每个 tick 为 100 纳秒。
const UNIX_EPOCH_MILLIS: u64 = 62_135_596_800_000;
const MAX_DATETIME_MILLIS: u64 = 315_537_897_599_999;
const TICKS_PER_MILLISECOND: u64 = 10_000;

// 先确认 HSET 成功，再改同一个键的期限；错误类型的现存键保留其原有 TTL。
const WRITE_ENTRY: &str = r#"
redis.call('HSET', KEYS[1], 'absexp', ARGV[1], 'sldexp', ARGV[2], 'data', ARGV[3])
if ARGV[4] == '-1' then
    redis.call('PERSIST', KEYS[1])
else
    redis.call('PEXPIRE', KEYS[1], ARGV[4])
end
return 1
"#;

// 原子读取并续期。先将 tick 的十进制文本截到毫秒，再转换为 Lua 数值，避免双精度舍入。
const READ_ENTRY: &str = r#"
local fields = redis.call('HMGET', KEYS[1], 'absexp', 'sldexp', 'data')
if not fields[3] then return false end
local sliding = -1
if fields[2] and fields[2] ~= '-1' then
    sliding = tonumber(string.sub(fields[2], 1, -5)) or 0
    local ttl = sliding
    if fields[1] and fields[1] ~= '-1' then
        local absolute = tonumber(string.sub(fields[1], 1, -5)) or 0
        local time = redis.call('TIME')
        local now = time[1] * 1000 + math.floor(time[2] / 1000)
        ttl = math.min(ttl, absolute - 62135596800000 - now)
    end
    redis.call('PEXPIRE', KEYS[1], ttl)
    if ttl <= 0 then return false end
end
return {fields[3], redis.call('PTTL', KEYS[1]), sliding}
"#;

/// 通过 ASP.NET Core RedisCache 的哈希协议共享字节缓存。
pub struct RedisHashCache {
    connection: redis::aio::ConnectionManager,
    prefix: String,
}

impl RedisHashCache {
    /// prefix 与 .NET RedisCacheOptions.InstanceName 完全相同，含所需分隔符。
    pub async fn new(connection: &str, prefix: &str) -> Result<Self, CacheError> {
        Ok(Self {
            connection: connect(connection).await?,
            prefix: prefix.to_owned(),
        })
    }

    fn key(&self, key: &str) -> Result<String, CacheError> {
        validate_key(key)?;
        Ok(format!("{}{key}", self.prefix))
    }
}

fn ticks(millis: u64) -> Result<i64, CacheError> {
    millis
        .checked_mul(TICKS_PER_MILLISECOND)
        .and_then(|value| i64::try_from(value).ok())
        .ok_or_else(|| CacheError::InvalidArgument {
            message: "过期时间超出 TimeSpan 范围".into(),
        })
}

#[async_trait]
impl DistributedCache for RedisHashCache {
    async fn set_bytes(
        &self,
        key: &str,
        value: Vec<u8>,
        options: CacheEntryOptions,
    ) -> Result<(), CacheError> {
        let key = self.key(key)?;
        let now = SystemTime::now();
        let meta = options.to_metadata(now)?;
        let sliding = meta
            .sliding_expiration_ms
            .map(ticks)
            .transpose()?
            .unwrap_or(-1);
        let absolute = match (meta.expires_at_unix_ms, meta.sliding_expiration_ms) {
            (Some(unix_ms), None) => {
                let ms = unix_ms
                    .checked_add(UNIX_EPOCH_MILLIS)
                    .filter(|ms| *ms <= MAX_DATETIME_MILLIS)
                    .ok_or_else(|| CacheError::InvalidArgument {
                        message: "绝对过期时间超出 DateTime 范围".into(),
                    })?;
                ticks(ms)?
            }
            _ => -1,
        };
        let now_ms = system_time_to_unix_ms(now)?;
        let ttl = meta
            .expires_at_unix_ms
            .map(|end| i64::try_from(end.saturating_sub(now_ms)))
            .transpose()
            .map_err(|_| CacheError::InvalidArgument {
                message: "缓存期限超出 Redis 范围".into(),
            })?
            .unwrap_or(-1);
        redis::Script::new(WRITE_ENTRY)
            .key(key)
            .arg(absolute)
            .arg(sliding)
            .arg(value)
            .arg(ttl)
            .invoke_async::<()>(&mut self.connection.clone())
            .await
            .map_err(redis_error)
    }

    async fn get_entry(&self, key: &str) -> Result<Option<DistributedCacheEntry>, CacheError> {
        let now = system_time_to_unix_ms(SystemTime::now())?;
        let result: Option<(Vec<u8>, i64, i64)> = redis::Script::new(READ_ENTRY)
            .key(self.key(key)?)
            .invoke_async(&mut self.connection.clone())
            .await
            .map_err(redis_error)?;
        Ok(result.map(|(value, ttl, sliding)| DistributedCacheEntry {
            value,
            metadata: CacheMetadata::new(
                u64::try_from(ttl).ok().map(|ms| now.saturating_add(ms)),
                u64::try_from(sliding).ok(),
            ),
        }))
    }

    async fn remove(&self, key: &str) -> Result<(), CacheError> {
        self.connection
            .clone()
            .del::<_, ()>(self.key(key)?)
            .await
            .map_err(redis_error)
    }
}
