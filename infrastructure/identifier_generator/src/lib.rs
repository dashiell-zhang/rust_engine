//! 在写入数据库前分配雪花 ID。服务应共享宿主创建的 `IdentifierGenerator`，多实例可以通过 Redis 租约分配节点。

mod generator;
pub mod layout;
mod lease;
mod settings;

pub use generator::{IdentifierGenerator, IdentifierGeneratorError};
pub use settings::IdentifierGeneratorSettings;
