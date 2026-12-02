//! 适合重复读取的可序列化对象。宿主传入共享 L2 后端，`HybridCache` 为当前进程维护有容量和期限的 L1。

mod cache;
mod error;

pub use cache::HybridCache;
pub use error::HybridCacheError;
