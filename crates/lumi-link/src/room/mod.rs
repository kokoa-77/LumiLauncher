//! Lumi 联机房间状态机与可注入运行时边界。

mod helpers;
pub mod machine;
pub mod runtime;
pub mod types;

#[cfg(test)]
mod machine_cancel_tests;
#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod test_harness;

pub use machine::{RoomMachine, RoomMachineDeps};
pub use runtime::{RealLocalPackScanner, SharedHttpClients};
pub use types::*;
