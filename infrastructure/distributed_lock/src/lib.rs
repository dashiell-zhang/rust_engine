//! 跨实例互斥与限并发的接口。通过稳定的资源名称申请锁，在外部操作完成后显式等待句柄释放。

mod error;
mod guard;
mod lock;

pub use error::LockError;
pub use guard::{LockGuard, ReleaseCompletion};
pub use lock::DistributedLock;
