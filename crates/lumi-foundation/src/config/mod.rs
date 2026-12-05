//! 启动器配置。

pub mod settings;

pub use settings::{
    AfterLaunchBehavior, Appearance, ConcurrencyMode, DiskWriteMode, DownloadSettings,
    DownloadSourcePolicy, EffectsMode, EnvVar, GameLanguage, GameSettings, GcPreset, LaunchHooks,
    MeteredPolicy, OptionsSyncCategories, PROTECTED_SETTINGS, Platform, ProxyMode, ProxyScheme,
    ProxySettings, SegmentMode, Settings, SettingsError, SettingsSnapshot, SettingsStore,
    SettingsUpdate, SyncSettings, ThemeMode, WindowMode, WindowSettings, WorldSettings,
    clamp_memory_mb, clean_args, clean_env_vars, clean_hook_command, clean_window_title,
    validate_public_https_url,
};
