# 缓存读写

单实例开发可以用内存缓存。需要多个宿主读到同一个值时，选择 Redis 并为它们设置相同的库和键前缀。热点对象可通过 HybridCache 在每个实例增加一层短期缓存。

## 存取带有效期的值

下面是一个可直接作为 `src/main.rs` 的例子。在工作区 `presentation/<你的工程>` 下，将所需依赖加入该工程的 Cargo.toml。

```toml
[dependencies]
distributed_cache = { path = "../../infrastructure/distributed_cache" }
distributed_cache_memory = { path = "../../infrastructure/distributed_cache_memory" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

```rust
use distributed_cache::{CacheEntryOptions, DistributedCache};
use distributed_cache_memory::InMemoryCache;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), distributed_cache::CacheError> {
    let cache = InMemoryCache::new();
    let ttl = CacheEntryOptions::relative(Duration::from_secs(60));
    cache.set_bytes("catalog:language", b"zh-CN".to_vec(), ttl).await?;
    assert_eq!(cache.get_bytes("catalog:language").await?, Some(b"zh-CN".to_vec()));
    cache.remove("catalog:language").await?;
    assert!(cache.get_bytes("catalog:language").await?.is_none());
    Ok(())
}
```

业务方法可以接收 `&dyn DistributedCache`。要共享缓存，在宿主创建 `RedisCache::new(connection, prefix).await?` 并注入同一接口。固定截止时间使用 `CacheEntryOptions::absolute`；滑动有效期使用 `sliding`，读取命中会续期。读取和删除错误应交回调用方处理。

## 与 NetEngine 共享缓存

短信验证码和续签令牌需要在两个后端间流转时，在参与的 Rust 宿主中选择 Redis 哈希格式，连接到 NetEngine 使用的同一 Redis 数据库。`prefix` 填写 .NET 的 `RedisCacheOptions.InstanceName` 原值，包括分隔符。

```toml
[cache]
component = "redis_hash"
connection = "redis://host.docker.internal:6379/0"
prefix = "Example:"
```

哈希格式可读写字符串和二进制值，支持绝对过期与滑动续期。独立组件使用 `RedisHashCache::new(connection, prefix).await?`。已有 `component = "redis"` 的实例继续使用原有双键格式。切换格式会读到另一组缓存项，旧项按原期限保留。部署时协调依赖验证码或续签缓存的实例，共享业务对象还需约定相同的序列化格式。客户端 `/User/GetUser` 和 `/Authorize/GetFunctionList` 的响应缓存将动作名、路由值、请求参数和 Authorization 一起纳入键；相同输入可在两端命中同一份缓存。

## 缓存可序列化对象

对需要两层缓存的读取路径，将宿主的 L2 传给 `HybridCache::new(l2, 1000, 30)`，其中 1000 是 L1 容量，30 是 L1 秒数上限。调用 `set_json("catalog:published", &true, 60).await?` 写入，再用 `get_json::<bool>("catalog:published").await?` 读取。L1 也受 L2 截止时间约束。

需要在未命中时加载数据，可调用 `get_or_create_json(key, 60, factory)`。同一实例内，对相同键和结果类型的并发读取共用一次成功的加载。工厂失败或执行它的调用被取消后，其他调用可以重试。

更新业务数据后，`remove` 会删除当前实例的 L1 和共享 L2。其他实例的 L1 可通过[事件广播](event-bus.md)通知失效，或等待其短有效期结束。为服务方法自动关联缓存时，见[调用行为宏](invocation-macros.md)。
