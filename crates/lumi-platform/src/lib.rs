//! Lumi L0 跨平台 HAL 与全仓唯一受控 `unsafe` 隔离区。
//!
//! 职责边界：
//! - 隐藏子进程创建（[`process`]）；
//! - 三级安全文件物化与写前断链（[`cow`]：CoW Reflink → 不可变制品只读硬链接 → 独立原子复制）；
//! - 跨平台运行时特征探测（[`hal`]：macOS `-XstartOnFirstThread`、App Translocation、Linux Wayland+NVIDIA 兜底、Wrapper 数组传参）；
//! - Windows 专用系统调用封装（[`winmem`]：内存整理、提权启动、平滑最小化/还原过渡）。

pub mod clipboard;
pub mod cow;
pub mod desktop;
pub mod hal;
pub mod job;
pub mod process;
pub mod winmem;
