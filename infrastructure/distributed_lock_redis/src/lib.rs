use async_trait::async_trait;
use distributed_lock::{DistributedLock, LockError, LockGuard};
use md5::{Digest, Md5};
use redis::aio::ConnectionManager;
use std::time::Duration;

/// 使用 Redis 时间维护每个持有者的租约。
const UPDATE_LEASE: &str = r#"
local key = KEYS[1]
local owner = ARGV[1]
local time = redis.call('TIME')
local now = time[1] * 1000 + math.floor(time[2] / 1000)
local ttl = tonumber(ARGV[2])
if ttl > 9007199254740991 - now then
    return redis.error_reply('lease deadline exceeds exact integer range')
end
redis.call('ZREMRANGEBYSCORE', key, '-inf', now)

if ARGV[3] then
    if redis.call('ZCARD', key) >= tonumber(ARGV[3]) then return 0 end
elseif not redis.call('ZSCORE', key, owner) then
    return 0
end

redis.call('ZADD', key, now + ttl, owner)
local latest = redis.call('ZREVRANGE', key, 0, 0, 'WITHSCORES')
redis.call('PEXPIREAT', key, latest[2])
return 1
"#;

/// 基于 Redis 的分布式锁实现
///
/// 按名称共享有序集合，成员为各持有者的租约。
/// 内部持有 `ConnectionManager`，支持自动重连，可安全地克隆并在多个任务间共享引用
pub struct RedisLock {
    /// Redis 连接管理器
    ///
    /// `ConnectionManager` 内部维护单一连接并在断线时自动重连
    /// 克隆操作为 Arc 克隆，开销极低，多个任务可共享同一底层连接
    conn_mgr: ConnectionManager,

    /// Key 前缀，用于隔离不同服务或实例的锁命名空间
    ///
    /// 最终写入 Redis 的 key 格式为 `{prefix}{md5(key)}`
    prefix: String,
}

impl RedisLock {
    /// 通过连接字符串创建 Redis 锁实例
    ///
    /// 首次使用时建立共享连接，暂时不可达时允许之后重新连接。
    ///
    /// - `connection_str`：Redis 连接字符串，格式如 `redis://127.0.0.1/`
    /// - `prefix`：Key 前缀，建议使用服务名称或实例标识，避免不同服务的锁 key 冲突
    pub async fn new(connection_str: &str, prefix: &str) -> Result<Self, LockError> {
        let client = redis::Client::open(connection_str)
            .map_err(|error| LockError::InternalError(error.to_string()))?;
        let conn_mgr = ConnectionManager::new_lazy_with_config(client, Default::default())
            .map_err(|error| LockError::InternalError(error.to_string()))?;

        Ok(Self {
            conn_mgr,
            prefix: prefix.to_string(),
        })
    }

    fn make_key(&self, key: &str) -> String {
        let digest = Md5::digest(key.as_bytes());
        let hex: String = digest.iter().map(|byte| format!("{byte:02X}")).collect();
        format!("{}{hex}", self.prefix)
    }

    async fn try_acquire(
        &self,
        key: &str,
        expiry_ms: u64,
        limit: u32,
    ) -> Result<Option<LockGuard>, LockError> {
        let key = key.to_owned();
        let mut conn = self.conn_mgr.clone();
        let attempt = Box::pin(async move {
            let owner = uuid::Uuid::new_v4().to_string();
            let acquired = redis::Script::new(UPDATE_LEASE)
                .key(&key)
                .arg(&owner)
                .arg(expiry_ms)
                .arg(limit)
                .invoke_async::<bool>(&mut conn)
                .await;
            match acquired {
                Ok(granted) => Ok(granted.then(|| Self::build_guard(conn, key, owner))),
                Err(error) => {
                    // 回复失败时脚本可能已经授予租约。沿原连接异步移除本次成员。
                    drop(Self::build_guard(conn, key, owner));
                    Err(LockError::InternalError(error.to_string()))
                }
            }
        });

        // 取消后接管原申请。即使回复超时，也只尝试移除这次独有的成员。
        let runtime = tokio::runtime::Handle::try_current().ok();
        let mut pending = scopeguard::guard(attempt, move |attempt| {
            if let Some(runtime) = runtime {
                runtime.spawn(async move {
                    if let Ok(Some(guard)) = attempt.await {
                        guard.release().await;
                    }
                });
            }
        });
        let acquired = pending.as_mut().await;
        drop(scopeguard::ScopeGuard::into_inner(pending));
        acquired
    }

    /// 将锁时长安全转换为 Redis 使用的正整数毫秒数
    fn expiry_millis(expiry: Duration) -> Result<u64, LockError> {
        let millis = expiry.as_nanos().div_ceil(1_000_000);

        if millis == 0 || millis > i64::MAX as u128 {
            return Err(LockError::InvalidArgument {
                message: "expiry 必须处于 1 毫秒到 i64::MAX 毫秒之间".into(),
            });
        }

        Ok(millis as u64)
    }

    /// 构建 Redis 锁句柄
    ///
    /// 注入 fire-and-forget 风格的释放回调：drop 时在后台任务中执行所有权校验和删除
    /// Drop 不阻塞，显式 release 则等待脚本完成；两种方式都保留所有权校验
    ///
    /// Redis 锁的续期由 `RedisLock::renew` 通过连接执行，句柄本身不持有续期回调
    fn build_guard(conn: ConnectionManager, redis_key: String, value: String) -> LockGuard {
        let key_for_drop = redis_key.clone();
        let value_for_drop = value.clone();

        let release_fn = move || {
            let mut c = conn.clone();
            let k = key_for_drop.clone();
            let v = value_for_drop.clone();

            // 回调立即派发释放任务，Drop 与显式 release 共享同一执行路径。
            let task = tokio::runtime::Handle::try_current().ok().map(|runtime| {
                runtime.spawn(async move {
                    let result: Result<i64, _> = redis::cmd("ZREM")
                        .arg(&k).arg(v).query_async(&mut c).await;
                    if let Err(error) = result {
                        tracing::warn!(target: "distributed_lock.redis", key = %k, %error, "释放锁失败，保留业务结果并等待租约到期");
                    }
                })
            });
            Box::pin(async move {
                if let Some(task) = task {
                    let _ = task.await;
                }
            }) as distributed_lock::ReleaseCompletion
        };

        LockGuard::new_async(redis_key, value, Box::new(release_fn))
    }
}

#[async_trait]
impl DistributedLock for RedisLock {
    /// 阻塞式获取 Redis 锁
    ///
    /// 竞争期间按 100ms 间隔重试。
    async fn lock(
        &self,
        key: &str,
        expiry: Duration,
        semaphore: u32,
    ) -> Result<LockGuard, LockError> {
        if key.is_empty() {
            return Err(LockError::InvalidArgument {
                message: "key 不能为空".into(),
            });
        }

        if semaphore == 0 {
            return Err(LockError::InvalidArgument {
                message: "semaphore 必须大于 0".into(),
            });
        }

        let expiry = if expiry.is_zero() {
            Duration::from_secs(60)
        } else {
            expiry
        };
        let expiry_ms = Self::expiry_millis(expiry)?;
        let now = tokio::time::Instant::now();
        let deadline = now
            .checked_add(expiry)
            .ok_or_else(|| LockError::InvalidArgument {
                message: "expiry 超出 Tokio Instant 可表示范围".into(),
            })?;
        let redis_key = self.make_key(key);
        loop {
            if let Some(guard) = self.try_acquire(&redis_key, expiry_ms, semaphore).await? {
                return Ok(guard);
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
            if tokio::time::Instant::now() >= deadline {
                break;
            }
        }
        Err(LockError::Timeout {
            key: key.to_owned(),
        })
    }

    /// 非阻塞式尝试获取 Redis 锁
    ///
    /// 已达到本次申请的并发上限时返回 None。
    async fn try_lock(
        &self,
        key: &str,
        expiry: Duration,
        semaphore: u32,
    ) -> Result<Option<LockGuard>, LockError> {
        if key.is_empty() {
            return Err(LockError::InvalidArgument {
                message: "key 不能为空".into(),
            });
        }

        if semaphore == 0 {
            return Err(LockError::InvalidArgument {
                message: "semaphore 必须大于 0".into(),
            });
        }

        let expiry = if expiry.is_zero() {
            Duration::from_secs(60)
        } else {
            expiry
        };
        let expiry_ms = Self::expiry_millis(expiry)?;
        let redis_key = self.make_key(key);
        self.try_acquire(&redis_key, expiry_ms, semaphore).await
    }

    /// 续期 Redis 锁
    ///
    /// 仅延长尚未过期的当前持有者租约。
    async fn renew(&self, handle: &LockGuard, expiry: Duration) -> Result<bool, LockError> {
        let expiry = if expiry.is_zero() {
            Duration::from_secs(60)
        } else {
            expiry
        };
        let expiry_ms = Self::expiry_millis(expiry)?;
        let mut conn = self.conn_mgr.clone();

        // invoke_async 在 Redis 中以 EVAL 方式原子执行脚本
        let result: i64 = redis::Script::new(UPDATE_LEASE)
            .key(&handle.lock_key)
            .arg(&handle.lock_value)
            .arg(expiry_ms)
            .invoke_async(&mut conn)
            .await
            .map_err(|error| LockError::InternalError(error.to_string()))?;

        Ok(result == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_milliseconds_round_up() {
        assert_eq!(
            RedisLock::expiry_millis(Duration::from_nanos(1)).unwrap(),
            1
        );
        assert_eq!(
            RedisLock::expiry_millis(Duration::from_micros(1001)).unwrap(),
            2
        );
    }

    #[tokio::test]
    #[ignore = "需要设置专用 TEST_REDIS_URL"]
    async fn refused_lease_leaves_no_owner_and_wait_does_not_exceed_deadline() {
        let url = std::env::var("TEST_REDIS_URL").unwrap();
        let lock = RedisLock::new(&url, "test:lease:").await.unwrap();
        let name = uuid::Uuid::new_v4().to_string();
        assert!(
            lock.try_lock(&name, Duration::from_millis(i64::MAX as u64), 1)
                .await
                .is_err()
        );
        let holder = lock
            .try_lock(&name, Duration::from_millis(150), 1)
            .await
            .unwrap()
            .unwrap();
        // 在最后一次轮询与截止时间之间释放；逾期唤醒不得再执行获取脚本。
        let waiting = lock.lock(&name, Duration::from_millis(80), 1);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("等待期间不应取得另一持有者的锁"),
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
        holder.release().await;
        tokio::time::sleep(Duration::from_millis(85)).await;
        assert!(matches!(waiting.await, Err(LockError::Timeout { .. })));
        lock.try_lock(&name, Duration::from_secs(1), 1)
            .await
            .unwrap()
            .unwrap()
            .release()
            .await;
    }
}
