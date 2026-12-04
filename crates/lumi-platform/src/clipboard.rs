//! 跨平台纯文本剪贴板写入原语（零 GUI 依赖、隐藏子进程、100% 数组传参）。

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use crate::process::hidden_std_command;

/// 剪贴板写入错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardError {
    Unsupported,
    SpawnFailed,
    WriteFailed,
    NonZeroExit,
}

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("当前系统不支持后端直接复制"),
            Self::SpawnFailed => f.write_str("无法调用系统剪贴板"),
            Self::WriteFailed => f.write_str("写入剪贴板失败"),
            Self::NonZeroExit => f.write_str("剪贴板命令执行失败"),
        }
    }
}

impl std::error::Error for ClipboardError {}

/// 将纯 ASCII/UTF-8 文本写入系统剪贴板（阻塞调用，调用方应在 `spawn_blocking` 中运行）。
pub fn copy_text(text: &str) -> Result<(), ClipboardError> {
    #[cfg(windows)]
    {
        pipe_to_command("clip", &[], text)
    }
    #[cfg(target_os = "macos")]
    {
        pipe_to_command("pbcopy", &[], text)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux 优先 Wayland `wl-copy`，依次回退 `xclip`、`xsel`
        pipe_to_command("wl-copy", &[], text)
            .or_else(|_| pipe_to_command("xclip", &["-selection", "clipboard"], text))
            .or_else(|_| pipe_to_command("xsel", &["--clipboard", "--input"], text))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = text;
        Err(ClipboardError::Unsupported)
    }
}

#[cfg(any(windows, unix))]
fn pipe_to_command(program: &str, args: &[&str], text: &str) -> Result<(), ClipboardError> {
    let mut cmd = hidden_std_command(Path::new(program));
    crate::desktop::apply_host_env(&mut cmd);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ClipboardError::SpawnFailed)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|_| ClipboardError::WriteFailed)?;
    }
    let status = child.wait().map_err(|_| ClipboardError::WriteFailed)?;
    if !status.success() {
        return Err(ClipboardError::NonZeroExit);
    }
    Ok(())
}
