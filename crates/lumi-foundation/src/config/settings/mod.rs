//! 全局设置：读写 `settings.json`。
//!
//! - 文件不存在 → 用默认值；
//! - 文件损坏 → 把坏文件改名备份成 `settings.json.corrupt-<时间戳>`，再用默认值，不让启动器打不开；
//! - 带 `schemaVersion`，以后改格式时在 [`migrate`] 里兼容旧数据；
//! - 写入走原子写；改设置一律在一把锁里「读最新 → 改 → 存」（[`SettingsStore::update`] / [`SettingsStore::patch`]）。

use serde::{Deserialize, Serialize};

mod link;
mod network;
mod patch;
mod store;
pub use link::{
    DEFAULT_LINK_MAX_PLAYERS, LinkNodeRegion, LinkSettings, MAX_CUSTOM_NODES, MAX_LINK_PLAYERS,
    MAX_NODE_URL_LEN, MIN_LINK_PLAYERS, NodeUrlError, sanitize_custom_nodes, validate_node_url,
};
use network::default_true;
pub use network::{
    ConcurrencyMode, DiskWriteMode, DownloadSettings, DownloadSourcePolicy, MeteredPolicy,
    ProxyMode, ProxyScheme, ProxySettings, SegmentMode, validate_public_https_url,
};
pub use patch::PROTECTED as PROTECTED_SETTINGS;
pub use store::{SettingsError, SettingsSnapshot, SettingsStore, SettingsUpdate};
use store::{migrate, with_defaults};

pub const CURRENT_SCHEMA_VERSION: u32 = 2;
const MIN_CONCURRENCY: u32 = 1;
const MAX_CONCURRENCY: u32 = 128;
const DEFAULT_CONCURRENCY: u32 = 32;
const DEFAULT_SEGMENTS_PER_FILE: u8 = 16;
const MIN_SEGMENTS_PER_FILE: u8 = 1;
const MAX_SEGMENTS_PER_FILE: u8 = 32;
const DEFAULT_DISK_WRITERS: u8 = 12;
const MIN_DISK_WRITERS: u8 = 1;
const MAX_DISK_WRITERS: u8 = 32;
const MAX_SPEED_LIMIT_KIB: u32 = 1_048_576; // 1 GiB/s
const DEFAULT_METERED_LIMIT_KIB: u32 = 2_048; // 2 MiB/s
const MIN_METERED_LIMIT_KIB: u32 = 128;
const MIN_MEMORY_MB: u32 = 512;
const MAX_MEMORY_MB: u32 = 65536;
/// 自定义参数最长多少个字符（防止误粘贴一大段东西进来）
const MAX_ARGS_CHARS: usize = 4000;
/// 游戏窗口宽高的范围（像素）
const MIN_WINDOW_WIDTH: u32 = 320;
const MIN_WINDOW_HEIGHT: u32 = 240;
const MAX_WINDOW_SIDE: u32 = 16384;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub schema_version: u32,
    pub appearance: Appearance,
    pub download: DownloadSettings,
    pub game: GameSettings,
    /// 世界与存储：自动备份与自定义备份目录
    pub worlds: WorldSettings,
    /// 本机跨实例同步
    pub sync: SyncSettings,
    /// 多人联机偏好与自定义中转节点
    pub link: LinkSettings,
    /// 语言与资源翻译设置
    pub language: LanguageSettings,
    /// 启动时自动静默检查启动器更新（默认开）
    pub auto_check_updates: bool,
    /// 允许采集并上报脱敏诊断与运行遥测（默认开，关闭后实时停发并清空本地队列）
    pub telemetry_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            appearance: Appearance::default(),
            download: DownloadSettings::default(),
            game: GameSettings::default(),
            worlds: WorldSettings::default(),
            sync: SyncSettings::default(),
            link: LinkSettings::default(),
            language: LanguageSettings::default(),
            auto_check_updates: true,
            telemetry_enabled: true,
        }
    }
}

/// 每个世界最多留几份自动备份的范围
const MIN_KEEP_BACKUPS: u32 = 1;
const MAX_KEEP_BACKUPS: u32 = 20;

/// 世界的设置
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WorldSettings {
    /// 自动备份：正常退出游戏后备份这次玩过的世界、从首页进世界前世界变过也先备一份。
    /// 默认关闭以节省磁盘空间；需要时可在设置中开启
    pub auto_backup: bool,
    /// 每个世界最多留几份自动备份（手动的、恢复前的不算）
    pub keep_backups: u32,
    /// 自定义世界备份存放根目录；`None` 时存放在各实例的 `Lumi/backups/`
    pub backup_dir: Option<String>,
    /// 世界成长相册：游玩期间每个游戏日归档一张快照，默认开启
    #[serde(default = "default_true")]
    pub album_enabled: bool,
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self {
            auto_backup: false,
            keep_backups: 3,
            backup_dir: None,
            album_enabled: true,
        }
    }
}

/// `options.txt` 跨实例同步的细分分类
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct OptionsSyncCategories {
    /// 按键绑定（`key_*`）
    pub keybinds: bool,
    /// 音频与音量（`soundCategory_*` 等）
    pub audio: bool,
    /// 视频与画面（FOV、视距、帧率上限、全屏、画质等）
    pub video: bool,
    /// 辅助功能、字幕、聊天框与语言
    pub accessibility: bool,
}

impl Default for OptionsSyncCategories {
    fn default() -> Self {
        Self {
            keybinds: true,
            audio: true,
            video: false,
            accessibility: true,
        }
    }
}

/// 本机跨实例同步设置（纯本机、零云端，支持按资产独立开关）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SyncSettings {
    /// 总开关：开启后启动前拉取共享库、正常退出后增量回写共享库
    pub enabled: bool,
    /// 同步游戏设置（`options.txt`，按下方分类安全合并）
    pub options: bool,
    /// `options.txt` 分类开关
    pub options_categories: OptionsSyncCategories,
    /// 同步多人服务器列表（`servers.dat`，NBT 无损去重合并）
    pub servers: bool,
    /// 同步共享资源包（`resourcepacks/`，同盘硬链接）
    pub resource_packs: bool,
    /// 同步共享光影包（`shaderpacks/`，同盘硬链接）
    pub shader_packs: bool,
    /// 同步命令历史记录（`command_history.txt`，按行去重合并）
    #[serde(default)]
    pub command_history: bool,
    /// 同步保存的创造模式物品栏（`hotbar.nbt`，安全镜像 + 首次自动备份）
    #[serde(default)]
    pub hotbar: bool,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            options: true,
            options_categories: OptionsSyncCategories::default(),
            servers: true,
            resource_packs: false,
            shader_packs: false,
            command_history: false,
            hotbar: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    pub theme: ThemeMode,
    /// 减少动效（另外也会跟随系统的「减少动态效果」设置）。
    pub reduce_motion: bool,
    /// 画面效果：自动（老电脑用流畅）/ 流畅 / 精美
    pub effects: EffectsMode,
    /// 自动封面：玩的时候悄悄截游戏画面当这个世界的封面（默认开）
    pub auto_cover: bool,
    /// 随世界封面动态切换主色（默认开启）；关闭后固定使用下方选定主色。
    pub accent_follow_world: bool,
    /// 自己选的主色：色相 0–360、彩度 0–0.3，亮度按对比度自动算。
    /// 跟着世界变时，没有截图的世界、还没进过世界时也用它
    pub accent_hue: f64,
    pub accent_chroma: f64,
    /// 界面全局缩放百分比（85 / 95 / 100 / 110 / 125，默认 100）
    #[serde(default = "default_ui_scale_percent")]
    pub ui_scale_percent: u8,
}

/// 默认主色：天空蓝（和 `lib/themeEngine.ts` 的 `DEFAULT_ACCENT` 一样）
const DEFAULT_ACCENT_HUE: f64 = 245.0;
const DEFAULT_ACCENT_CHROMA: f64 = 0.15;
const MAX_ACCENT_CHROMA: f64 = 0.3;
const UI_SCALE_STEPS: [u8; 5] = [85, 95, 100, 110, 125];

const fn default_ui_scale_percent() -> u8 {
    100
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            reduce_motion: false,
            effects: EffectsMode::default(),
            auto_cover: true,
            accent_follow_world: true,
            accent_hue: DEFAULT_ACCENT_HUE,
            accent_chroma: DEFAULT_ACCENT_CHROMA,
            ui_scale_percent: 100,
        }
    }
}

/// 画面效果。流畅：过渡更短、不做位移和缩放动画、首页封面不铺满整窗，给低配电脑用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum EffectsMode {
    #[default]
    Auto,
    Lite,
    Rich,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// 内容平台（「首选平台」）。和 `content::ContentSource` 的写法一样
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    #[default]
    Modrinth,
    CurseForge,
}

/// 游戏相关的默认设置（以后每个实例可以单独覆盖）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct GameSettings {
    /// 内存自动分配（按电脑内存和模组数量）；关掉就用下面手动指定的值
    pub memory_auto: bool,
    /// 手动指定的最大内存（MB）
    pub max_memory_mb: u32,
    /// 游戏目录（.minecraft）的完整路径；`None` 用默认位置。只由后端的「选择文件夹」窗口写入
    pub directory: Option<String>,
    /// 垃圾回收预设
    pub gc_preset: GcPreset,
    /// 自定义 JVM 参数（用户输入的原文，启动时按空格和引号拆成数组）
    pub jvm_args: String,
    /// 自定义游戏参数（同上，加在最后，例如 `--fullscreen`）
    pub game_args: String,
    /// 高性能显卡：启动前在 Windows「图形设置」里让 Java 用高性能显卡（双显卡笔记本有用，默认开）
    pub high_performance_gpu: bool,
    /// 游戏窗口：游戏默认 / 自定义宽高 / 全屏
    pub window: WindowSettings,
    /// 启动游戏时额外加的环境变量
    pub env_vars: Vec<EnvVar>,
    /// 兼容旧字段：与 `after_launch == AfterLaunchBehavior::Release` 同步。
    pub release_webview_while_playing: bool,
    /// 实例首次启动时的默认游戏语言（仅实例尚无语言配置时写入 `options.txt`）。
    pub default_language: GameLanguage,
    /// 游戏进入可玩界面后启动器窗口的行为：保持显示 / 最小化 / 释放界面。
    pub after_launch: AfterLaunchBehavior,
    /// 游戏退出后自动恢复并聚焦启动器窗口（默认开）。
    pub refocus_on_exit: bool,
    /// 启动钩子：启动前 / 退出后执行的本地命令（默认空）
    pub hooks: LaunchHooks,
    /// 自定义游戏窗口标题模板（空字符串表示使用 Minecraft 默认标题，支持 `{instance}` / `{version}` / `{loader}` / `{player}`）
    pub custom_window_title: String,
    /// Discord 活动状态（纯本地命名管道，默认关闭）
    pub discord_rpc: bool,
    /// 点击主窗口右上角关闭按钮时最小化到系统托盘，而非退出启动器（默认关）
    pub close_to_tray: bool,
    /// 游戏异常退出后自动展开日志抽屉以便排查（默认开）
    pub auto_open_crash_log: bool,
}

/// 启动钩子命令（在游戏启动前与退出后运行）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LaunchHooks {
    /// 启动前运行的命令（非零退出码会中止启动）
    pub pre_launch: String,
    /// 游戏退出后运行的命令
    pub post_exit: String,
}

impl LaunchHooks {
    pub fn normalized(mut self) -> Self {
        self.pre_launch = clean_hook_command(&self.pre_launch);
        self.post_exit = clean_hook_command(&self.post_exit);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.pre_launch.is_empty() && self.post_exit.is_empty()
    }
}

pub fn clean_hook_command(text: &str) -> String {
    text.split(['\r', '\n'])
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .chars()
        .filter(|c| *c != '\0')
        .take(1000)
        .collect()
}

pub fn clean_window_title(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect()
}

/// 实例首次启动时的默认游戏语言
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum GameLanguage {
    /// 跟随启动器界面语言（中文用 `zh_cn`，其他用 `en_us`）
    #[default]
    FollowLauncher,
    /// 不预设，保留 Minecraft 默认语言
    GameDefault,
    ZhCn,
    ZhTw,
    EnUs,
    JaJp,
}

impl GameLanguage {
    /// 解析为写入 `options.txt` 的 Minecraft 语言代码；`GameDefault` 返回 `None`。
    pub fn resolve(self, ui_language: Option<&str>) -> Option<&'static str> {
        match self {
            Self::FollowLauncher => {
                if ui_language.is_some_and(|l| l.to_ascii_lowercase().starts_with("zh")) {
                    Some("zh_cn")
                } else {
                    Some("en_us")
                }
            }
            Self::GameDefault => None,
            Self::ZhCn => Some("zh_cn"),
            Self::ZhTw => Some("zh_tw"),
            Self::EnUs => Some("en_us"),
            Self::JaJp => Some("ja_jp"),
        }
    }
}

/// 游戏启动后的启动器窗口行为
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AfterLaunchBehavior {
    /// 保持启动器窗口显示
    #[default]
    Keep,
    /// 最小化启动器窗口
    Minimize,
    /// 释放启动器界面以降低内存占用（可从系统托盘恢复）
    Release,
}

/// 一个环境变量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

/// 环境变量最多几个、名字和值最长多少个字符
const MAX_ENV_VARS: usize = 64;
const MAX_ENV_NAME_CHARS: usize = 256;

/// 整理环境变量：名字去掉首尾空白；名字为空、带「=」或控制字符的去掉（系统不认）；同名的留后面那个；太多、太长的截断
pub fn clean_env_vars(vars: &[EnvVar]) -> Vec<EnvVar> {
    let mut out: Vec<EnvVar> = Vec::new();
    for var in vars {
        let name = var.name.trim();
        let valid = !name.is_empty()
            && name.chars().count() <= MAX_ENV_NAME_CHARS
            && !name.contains('=')
            && !name.chars().any(char::is_control);
        if !valid {
            continue;
        }
        let value: String = var
            .value
            .chars()
            .filter(|c| *c != '\0')
            .take(MAX_ARGS_CHARS)
            .collect();
        // Windows 的环境变量名不分大小写
        out.retain(|v| !v.name.eq_ignore_ascii_case(name));
        out.push(EnvVar {
            name: name.to_owned(),
            value,
        });
    }
    out.truncate(MAX_ENV_VARS);
    out
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            memory_auto: true,
            max_memory_mb: 4096,
            directory: None,
            gc_preset: GcPreset::default(),
            jvm_args: String::new(),
            game_args: String::new(),
            high_performance_gpu: true,
            window: WindowSettings::default(),
            env_vars: Vec::new(),
            release_webview_while_playing: false,
            default_language: GameLanguage::default(),
            after_launch: AfterLaunchBehavior::default(),
            refocus_on_exit: true,
            hooks: LaunchHooks::default(),
            custom_window_title: String::new(),
            discord_rpc: false,
            close_to_tray: false,
            auto_open_crash_log: true,
        }
    }
}

/// 跨进程/前端语言与资源翻译偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum TranslationProvider {
    #[default]
    Auto,
    Bilibili,
    Bing,
    Google,
}

/// 资源详情一键机翻目标语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum TranslationTarget {
    #[default]
    FollowLauncher,
    ZhCn,
    ZhTw,
    EnUs,
}

impl TranslationTarget {
    /// 解析为内部标准化语言标签（`zh-CN` / `zh-TW` / `en`）。
    pub fn resolve(self, ui_language: &str) -> &'static str {
        match self {
            Self::FollowLauncher => {
                let lower = ui_language.trim().to_ascii_lowercase();
                if lower.starts_with("zh-tw")
                    || lower.starts_with("zh-hk")
                    || lower.starts_with("zh-hant")
                {
                    "zh-TW"
                } else if lower.starts_with("zh") {
                    "zh-CN"
                } else {
                    "en"
                }
            }
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::EnUs => "en",
        }
    }
}

/// 设置 →「语言与翻译」专栏持久化配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LanguageSettings {
    /// 是否在资源详情页启用一键机翻入口（默认开）
    pub machine_translate_enabled: bool,
    /// 一键机翻引擎：自动（Bing 优先失败回退 Google）/ 必应 / Google
    pub translation_provider: TranslationProvider,
    /// 一键机翻目标语言
    pub translation_target: TranslationTarget,
}

impl Default for LanguageSettings {
    fn default() -> Self {
        Self {
            machine_translate_enabled: true,
            translation_provider: TranslationProvider::Auto,
            translation_target: TranslationTarget::FollowLauncher,
        }
    }
}

/// 默认游戏窗口：游戏默认 / 自定义宽高 / 全屏
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum WindowMode {
    /// 不管，游戏自己定（854 × 480，或者上次在游戏里设的全屏）
    #[default]
    Default,
    /// 用下面的宽高
    Custom,
    /// 启动后自动最大化游戏窗口
    Maximized,
    /// 全屏启动（加 `--fullscreen`）
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WindowSettings {
    pub mode: WindowMode,
    /// 自定义时的宽高（像素）；别的模式下只是记着，切回自定义时还在
    pub width: u32,
    pub height: u32,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            mode: WindowMode::Default,
            width: 1280,
            height: 720,
        }
    }
}

impl WindowSettings {
    /// 宽高拉回合理范围（太小游戏会自己放大，太大没有意义）
    pub fn normalized(mut self) -> Self {
        self.width = self.width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_SIDE);
        self.height = self.height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_SIDE);
        self
    }
}

/// 垃圾回收预设。用户自己在 JVM 参数里写了垃圾回收器时，预设不加（两个会冲突，Java 直接起不来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum GcPreset {
    /// G1，参数和官方启动器一样（所有 Java 版本都能用）
    #[default]
    Auto,
    /// ZGC：停顿更短，内存给得多时更明显；Java 15 起才有，更老的 Java 自动退回 G1
    Zgc,
    /// 不加，用 Java 自己的默认
    Off,
}

impl Settings {
    /// 把越界的值拉回合法范围，并写上当前格式版本。
    pub fn normalized(mut self) -> Self {
        self.schema_version = CURRENT_SCHEMA_VERSION;
        let hue = self.appearance.accent_hue;
        self.appearance.accent_hue = if hue.is_finite() {
            hue.rem_euclid(360.0)
        } else {
            DEFAULT_ACCENT_HUE
        };
        let chroma = self.appearance.accent_chroma;
        self.appearance.accent_chroma = if chroma.is_finite() {
            chroma.clamp(0.0, MAX_ACCENT_CHROMA)
        } else {
            DEFAULT_ACCENT_CHROMA
        };
        self.download.max_concurrency = self
            .download
            .max_concurrency
            .clamp(MIN_CONCURRENCY, MAX_CONCURRENCY);
        self.download.max_segments_per_file = self
            .download
            .max_segments_per_file
            .clamp(MIN_SEGMENTS_PER_FILE, MAX_SEGMENTS_PER_FILE);
        self.download.max_disk_writers = self
            .download
            .max_disk_writers
            .clamp(MIN_DISK_WRITERS, MAX_DISK_WRITERS);
        self.download.speed_limit_kib_per_sec = self
            .download
            .speed_limit_kib_per_sec
            .min(MAX_SPEED_LIMIT_KIB);
        self.download.metered_speed_limit_kib_per_sec = self
            .download
            .metered_speed_limit_kib_per_sec
            .clamp(MIN_METERED_LIMIT_KIB, MAX_SPEED_LIMIT_KIB);
        self.download.custom_doh_url = self
            .download
            .custom_doh_url
            .take()
            .and_then(|u| validate_public_https_url(&u));
        self.download.custom_mirror_root = self
            .download
            .custom_mirror_root
            .take()
            .and_then(|u| validate_public_https_url(&u));
        self.download.source_policy = DownloadSourcePolicy::OfficialOnly;
        self.download.modrinth_fallback_mirror = false;
        self.appearance.ui_scale_percent = UI_SCALE_STEPS
            .into_iter()
            .min_by_key(|&step| step.abs_diff(self.appearance.ui_scale_percent))
            .unwrap_or(100);
        self.game.max_memory_mb = clamp_memory_mb(self.game.max_memory_mb);
        self.game.directory = self
            .game
            .directory
            .take()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        self.download.claim_folder = self
            .download
            .claim_folder
            .take()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        self.download.proxy = self.download.proxy.normalized();
        self.game.jvm_args = clean_args(&self.game.jvm_args);
        self.game.game_args = clean_args(&self.game.game_args);
        self.game.window = self.game.window.normalized();
        self.game.env_vars = clean_env_vars(&self.game.env_vars);
        self.game.release_webview_while_playing =
            self.game.after_launch == AfterLaunchBehavior::Release;
        self.game.hooks = self.game.hooks.normalized();
        self.game.custom_window_title = clean_window_title(&self.game.custom_window_title);
        self.worlds.keep_backups = self
            .worlds
            .keep_backups
            .clamp(MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS);
        self.worlds.backup_dir = self
            .worlds
            .backup_dir
            .take()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        self.link = self.link.normalized();
        self
    }

    /// 导出可迁移的偏好 JSON：不写只属于这台电脑的几项（见 [`Self::keep_machine_bound`]），且不包含任何登录凭据。
    pub fn export_portable(&self) -> Result<String, serde_json::Error> {
        let mut portable = self.clone().normalized();
        portable.keep_machine_bound(&Self::default());
        serde_json::to_string_pretty(&portable)
    }

    /// 从导出的偏好 JSON 解析设置：走版本迁移、缺省补齐和范围规范化，只属于这台电脑的几项保留本机原来的值。
    pub fn import_portable(&self, raw: &str) -> Result<Self, serde_json::Error> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        let mut imported = with_defaults(migrate(value))?.normalized();
        imported.keep_machine_bound(self);
        Ok(imported)
    }

    /// 只属于这台电脑、不随偏好文件走的几项，从 `from` 照搬：
    /// 本机目录路径、本机自定义联机节点列表，以及会在这台电脑上执行命令的启动前后命令、环境变量、自定义 Java 参数。
    /// 别人分享的偏好文件不能借这几项在导入的电脑上执行命令，导出时也不带出玩家自己填的值。
    fn keep_machine_bound(&mut self, from: &Self) {
        self.game.directory = from.game.directory.clone();
        self.download.claim_folder = from.download.claim_folder.clone();
        self.download.proxy = from.download.proxy.clone();
        self.download.custom_doh_url = from.download.custom_doh_url.clone();
        self.download.custom_mirror_root = from.download.custom_mirror_root.clone();
        self.worlds.backup_dir = from.worlds.backup_dir.clone();
        self.game.hooks = from.game.hooks.clone();
        self.game.env_vars = from.game.env_vars.clone();
        self.game.jvm_args = from.game.jvm_args.clone();
        self.link.custom_nodes = from.link.custom_nodes.clone();
        self.telemetry_enabled = from.telemetry_enabled;
    }
}

/// 内存设置的合法范围（实例单独设置也用它）
pub fn clamp_memory_mb(mb: u32) -> u32 {
    mb.clamp(MIN_MEMORY_MB, MAX_MEMORY_MB)
}

/// 自定义参数：去掉首尾空白和换行（粘贴进来的多行变成一行），太长的截断
pub fn clean_args(text: &str) -> String {
    let joined = text.split(['\r', '\n']).collect::<Vec<_>>().join(" ");
    joined.trim().chars().take(MAX_ARGS_CHARS).collect()
}

#[cfg(test)]
mod tests;
