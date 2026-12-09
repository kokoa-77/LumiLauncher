//! 启动器核心库。
//!
//! 分层原则（详见 `ARCHITECTURE.md`）：
//! - 不依赖 Tauri，任何功能都能在单元测试和命令行工具里跑通；
//! - 模块从底到顶：`fs` / `config` ← `net` ← `meta` ← `java` / `auth`
//!   ← `install` / `content` / `modpack` ← `launch`，下层不许引用上层。

pub use lumi_auth as auth;
pub use lumi_content as content;
pub use lumi_foundation::{config, diagnosis, fs, hex, hydrator, jobs, now_millis, paths, redact};
pub use lumi_install as install;
pub use lumi_instance as instance;
pub use lumi_java as java;
pub use lumi_launch as launch;
pub use lumi_launch::capture;
pub use lumi_link as link;
pub use lumi_meta as meta;
pub use lumi_modpack as modpack;
pub use lumi_net as net;
pub use lumi_platform as platform;
pub use lumi_plugin as plugin;
pub use lumi_saves as saves;
pub use lumi_storage as storage_v2;

pub mod deep_link;
pub mod external;
pub mod shortcut;
pub mod storage;
pub mod sync;
pub mod upgrade;
