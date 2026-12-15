//! 启动器配置。

pub mod settings;

pub use settings::{
    AfterLaunchBehavior, Appearance, ConcurrencyMode, DEFAULT_LINK_MAX_PLAYERS, DiskWriteMode,
    DownloadSettings, DownloadSourcePolicy, EffectsMode, EnvVar, GameLanguage, GameSettings,
    GcPreset, LanguageSettings, LaunchHooks, LinkNodeRegion, LinkSettings, MAX_CUSTOM_NODES,
    MAX_LINK_PLAYERS, MAX_NODE_URL_LEN, MIN_LINK_PLAYERS, MeteredPolicy, NodeUrlError,
    OptionsSyncCategories, PROTECTED_SETTINGS, Platform, ProxyMode, ProxyScheme, ProxySettings,
    SegmentMode, Settings, SettingsError, SettingsSnapshot, SettingsStore, SettingsUpdate,
    SyncSettings, ThemeMode, TranslationProvider, TranslationTarget, WindowMode, WindowSettings,
    WorldSettings, clamp_memory_mb, clean_args, clean_env_vars, clean_hook_command,
    clean_window_title, sanitize_custom_nodes, validate_node_url, validate_public_https_url,
};
