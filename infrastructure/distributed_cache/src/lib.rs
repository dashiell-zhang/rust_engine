//! 缓存的字节接口、扩展方法及过期策略。业务可以接收 `&dyn DistributedCache`，由宿主注入内存或 Redis 后端。

mod cache;
mod error;
mod extensions;
pub mod options;

pub use cache::{DistributedCache, DistributedCacheEntry};
pub use error::CacheError;
pub use extensions::DistributedCacheExt;
pub use options::{CacheEntryOptions, CacheExpiry};
