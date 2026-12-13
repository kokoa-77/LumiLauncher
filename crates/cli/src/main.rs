//! `mcl`：启动器命令行调试工具。
//!
//! 每个核心功能（下载、安装、启动、内容管理）都先在这里加一个子命令跑通，再接到界面。

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use launcher_core::config::SettingsStore;
use launcher_core::fs::safe_join;
use launcher_core::instance;
use launcher_core::java::JavaRequest;
use launcher_core::net::{DownloadItem, Downloader, build_client};
use launcher_core::redact::redact;
use tokio_util::sync::CancellationToken;

mod helpers;
mod zh_names;
use helpers::*;

#[derive(Parser)]
#[command(name = "mcl", version, about = "启动器命令行调试工具")]
struct Cli {
    /// 调试数据目录（默认是当前目录下的 .mcl）
    #[arg(long, global = true, default_value = ".mcl")]
    data_dir: PathBuf,

    /// 同时下载的文件数
    #[arg(long, global = true, default_value_t = 32)]
    concurrency: usize,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 显示版本和数据目录
    Info,
    /// 显示当前设置（不存在时显示默认值）
    Settings,
    /// 检查一个外部路径能否安全地拼到目录下
    SafePath {
        /// 目标目录
        base: PathBuf,
        /// 外部给的相对路径，例如整合包里的文件名
        path: String,
    },
    /// 对一段文本做日志脱敏
    Redact {
        /// 要脱敏的文本
        text: String,
    },
    /// 列出 Minecraft 版本
    Versions {
        /// 也列出快照版
        #[arg(long)]
        snapshots: bool,
        /// 最多列几个
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// 下载单个文件（带校验、断点续传）
    Download {
        url: String,
        /// 保存到哪里
        out: PathBuf,
        /// 期望的 SHA-1
        #[arg(long)]
        sha1: Option<String>,
        /// 期望的大小（字节）
        #[arg(long)]
        size: Option<u64>,
    },
    /// 拉取一个版本：下载描述文件和客户端 jar 到游戏目录，并打印摘要
    Fetch {
        /// 版本号，例如 1.21.1
        version: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
    },
    /// 列出这台电脑上找到的 Java
    Java,
    /// 找一个能用的 Java，没有就下载 Mojang 官方运行时到游戏目录的 .mcl-java 里
    JavaInstall {
        /// 主版本号，例如 21
        major: u32,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
        /// 运行时组件名，例如 java-runtime-delta；不填按主版本号找
        #[arg(long)]
        component: Option<String>,
        /// 不用电脑上已有的 Java（模拟一台没装 Java 的电脑）
        #[arg(long)]
        no_system: bool,
    },
    /// 安装一个版本（完整校验每个文件），可以同时装 NeoForge
    Install {
        /// 游戏版本号，例如 1.21.1
        version: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
        /// 同时安装 NeoForge：写版本号（例如 21.1.265），或只写 --neoforge 装最新正式版
        #[arg(long, num_args = 0..=1, default_missing_value = "latest")]
        neoforge: Option<String>,
        /// 运行安装处理器用的 Java；不填自动选择
        #[arg(long)]
        java: Option<PathBuf>,
    },
    /// 列出某个游戏版本可用的 NeoForge
    Neoforge {
        /// 游戏版本号，例如 1.21.1；不填列出全部
        #[arg(long)]
        mc: Option<String>,
        /// 最多列几个
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// 游戏启动暂由 Lumi 桌面端完成
    Launch {
        /// 实例 ID 或版本号
        version: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
    },
    /// 把实例导出为整合包（支持 modrinth / curseforge / multimc / offline）
    Export {
        /// 实例 ID（instances 下的文件夹名）
        id: String,
        /// 导出到哪个文件
        out: PathBuf,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
        /// 导出格式：modrinth（默认）/ curseforge / multimc / offline
        #[arg(long, default_value = "modrinth")]
        format: String,
        /// 整合包自己的版本号
        #[arg(long, default_value = "1.0.0")]
        version: String,
        /// 只带这几项别的文件（第一层的名字，可以写多次）；写 --no-entries 一项都不带
        #[arg(long)]
        entry: Vec<String>,
        #[arg(long)]
        no_entries: bool,
        /// 带上的世界（存档文件夹名，可以写多次）
        #[arg(long)]
        world: Vec<String>,
        /// 只列出会导出什么，不写文件
        #[arg(long)]
        dry_run: bool,
    },
    /// 导入整合包（Modrinth .mrpack 或 CurseForge .zip），建成一个新实例。
    /// CurseForge 包要设环境变量 MCL_CURSEFORGE_KEY
    Import {
        /// 整合包文件
        pack: PathBuf,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
        /// 实例名；不填用整合包的名字
        #[arg(long)]
        name: Option<String>,
        /// 运行安装处理器用的 Java；不填自动选择
        #[arg(long)]
        java: Option<PathBuf>,
        /// 只检查、显示信息，不导入
        #[arg(long)]
        dry_run: bool,
        /// 补件时盯着的下载文件夹（默认是系统的「下载」文件夹）
        #[arg(long)]
        downloads: Option<PathBuf>,
    },
    /// 列出游戏目录里的实例
    Instances {
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
    },
    /// 列出一个实例里的单人世界（最近玩过的在前）
    Worlds {
        /// 实例名
        instance: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".mcl/game")]
        game_dir: PathBuf,
        /// 玩家官方 UUID（可选，仅用于匹配本地存档里的游玩时长统计）
        #[arg(long)]
        player_uuid: Option<String>,
    },
    /// 看一个别家的 .minecraft 里有哪些版本、各用哪个游戏目录（挂上）；不给路径时在电脑上找
    LinkScan { root: Option<PathBuf> },
    /// 列出别家启动器（Prism、CurseForge、ATLauncher、Modrinth App）的实例；给路径时只看那个文件夹
    ForeignList { folder: Option<PathBuf> },
    /// 认拖进窗口的文件是什么（整合包、模组、资源包、光影包、数据包、地图），和拖进启动器时一样
    DropInspect {
        /// 文件或文件夹，可以好几个
        paths: Vec<PathBuf>,
    },
    /// 截一个进程的窗口内容区（自动封面的截图方式），存成 PNG，顺便算细节分
    CaptureWindow {
        /// 进程号
        pid: u32,
        /// 存到哪
        #[arg(long, default_value = "capture.png")]
        out: PathBuf,
        /// 只在它是最前面的窗口时截（自动封面的规则）
        #[arg(long)]
        focused: bool,
    },
    /// 看内存：总共、可用（和任务管理器对照）、自动模式最多给多少、占内存最多的带窗口程序；
    /// 给了实例就顺便做一次启动前检查
    Memory {
        /// 实例名（做启动前检查用）
        instance: Option<String>,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".minecraft")]
        game_dir: PathBuf,
        /// 手动指定给游戏多少（MB）；不填按自动模式检查
        #[arg(long)]
        memory: Option<u32>,
    },
    /// 复制一个实例（不带世界），和界面里「⋯ → 复制」一样
    CopyInstance {
        /// 原实例名
        from: String,
        /// 新实例名
        to: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".minecraft")]
        game_dir: PathBuf,
    },
    /// 检查并更新实例里的模组（和界面里「检查更新 → 全部更新」一样）。
    /// 开发版设 `MCL_DEBUG_CRASH_AT_STEP=3` 可以在替换到第 3 步时直接退出，模拟启动器被关掉
    ContentUpdate {
        /// 实例名
        instance: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".minecraft")]
        game_dir: PathBuf,
        /// 只列出有哪些更新，不更新
        #[arg(long)]
        dry_run: bool,
    },
    /// 把实例上次没做完的改动退回改之前（启动器启动时也会自动做）
    ContentRecover {
        /// 实例名
        instance: String,
        /// 游戏目录（.minecraft）
        #[arg(long, default_value = ".minecraft")]
        game_dir: PathBuf,
    },
    /// 问一下我的世界服务器的状态（在线人数、延迟；没写端口时先查 SRV）
    ServerStatus {
        /// 服务器地址，例如 mc.example.com 或 127.0.0.1:25565
        address: String,
    },
    /// 看一个文件夹里的模组各认出什么中文名（读模组自带的语言文件，不联网）
    ZhScan {
        /// 放模组的文件夹（会往下找子文件夹）
        dir: PathBuf,
    },
    /// 从两个平台下载量最高的资源生成中文名表（支持多类型；跨平台关联时需 CurseForge 的 Key）
    ZhNamesBuild {
        /// 每个平台、每种类型取前多少个
        #[arg(long, default_value_t = 1000)]
        top: u32,
        /// 名表写到哪（已有的「我们翻的」会保留）
        #[arg(long, default_value = "crates/lumi-content/data/zh-names.json")]
        out: PathBuf,
        /// 核对用的表格（制表符分隔）
        #[arg(long)]
        report: Option<PathBuf>,
        /// 要采集的资源类型（逗号分隔）：mod, modpack, resourcepack, shader, datapack
        #[arg(long, default_value = "mod")]
        kinds: String,
        /// 仅从 Modrinth 官方接口拉取（无需 CurseForge Key）
        #[arg(long)]
        modrinth_only: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("warn,xcap=off")
        .with_target(false)
        .init();
    let cli = Cli::parse();

    match cli.command {
        Command::Info => {
            println!("mcl {}", env!("CARGO_PKG_VERSION"));
            println!("数据目录：{}", cli.data_dir.display());
        }
        Command::Settings => {
            let store = SettingsStore::open(cli.data_dir.join("settings.json"));
            println!("{}", serde_json::to_string_pretty(&store.get())?);
        }
        Command::SafePath { base, path } => match safe_join(&base, &path) {
            Ok(joined) => println!("安全：{}", joined.display()),
            Err(reason) => {
                println!("拒绝：{reason}");
                std::process::exit(2);
            }
        },
        Command::Redact { text } => println!("{}", redact(&text)),
        Command::Versions { snapshots, limit } => list_versions(snapshots, limit).await?,
        Command::Download {
            url,
            out,
            sha1,
            size,
        } => {
            let item = DownloadItem {
                urls: vec![url],
                path: out,
                sha1,
                size,
                ..Default::default()
            };
            run_downloads(&[item], cli.concurrency).await?;
            println!("完成");
        }
        Command::Fetch { version, game_dir } => {
            fetch_version(&version, &game_dir, cli.concurrency).await?;
        }
        Command::Java => list_java(),
        Command::JavaInstall {
            major,
            game_dir,
            component,
            no_system,
        } => {
            let game = game_dir_from(&game_dir)?;
            let request = JavaRequest { major, component };
            install_java(&game, &request, !no_system, cli.concurrency).await?;
        }
        Command::Neoforge { mc, limit } => list_neoforge(mc.as_deref(), limit).await?,
        Command::Install {
            version,
            game_dir,
            neoforge: loader,
            java,
        } => {
            let game = game_dir_from(&game_dir)?;
            let started = Instant::now();
            let id = match loader {
                Some(requested) => {
                    let loader_version = resolve_neoforge(&version, &requested).await?;
                    install_neoforge(&game, &loader_version, cli.concurrency, java.as_deref())
                        .await?
                }
                None => version,
            };
            let installed = install_version(&game, &id, cli.concurrency, false).await?;
            println!(
                "{} 安装完成：依赖库 + 客户端共 {} 个进类路径的文件，用时 {:.1} 秒",
                installed.version.id,
                installed.classpath.len(),
                started.elapsed().as_secs_f64()
            );
        }
        Command::Launch { .. } => {
            bail!("命令行暂未接通 Microsoft 账号验证。请在 Lumi 桌面端登录后启动游戏");
        }
        Command::Export {
            id,
            out,
            game_dir,
            format,
            version,
            entry,
            no_entries,
            world,
            dry_run,
        } => {
            use launcher_core::content::curseforge::CurseForge;
            use launcher_core::modpack::export::{self, ExportFormat, ExportGroup};
            let export_format = match format.trim().to_ascii_lowercase().as_str() {
                "modrinth" | "mrpack" => ExportFormat::Modrinth,
                "curseforge" | "cf" => ExportFormat::CurseForge,
                "multimc" | "mmc" | "prism" => ExportFormat::MultiMc,
                "offline" | "full" | "full-offline" => ExportFormat::FullOffline,
                other => bail!(
                    "不支持的导出格式：{other}（可选：modrinth / curseforge / multimc / offline）"
                ),
            };
            let game = game_dir_from(&game_dir)?;
            let instance = instance::load(&game, &id)?.context("这不是本启动器的实例")?;
            let started = Instant::now();
            let client = build_client()?;
            let cf = CurseForge::from_env(client.clone());
            let mut plan = export::scan_plan(&game, &instance).await?;
            if matches!(
                export_format,
                ExportFormat::Modrinth | ExportFormat::CurseForge
            ) {
                let _ = export::match_platforms(&client, &cf, &mut plan).await;
            }
            let preview = plan.preview(cf.usable());
            let mb = |bytes: f64| bytes / 1024.0 / 1024.0;
            let linked_count = preview
                .items
                .iter()
                .filter(|item| match export_format {
                    ExportFormat::Modrinth => item.modrinth_linked,
                    ExportFormat::CurseForge => item.curseforge_linked,
                    ExportFormat::MultiMc | ExportFormat::FullOffline => false,
                })
                .count();
            let default_bytes: f64 = preview
                .items
                .iter()
                .filter(|item| item.default_on)
                .map(|item| item.size)
                .sum();
            println!(
                "{}（{}{}）：共 {} 项（外链 {} 项，默认体积约 {:.1} MB）；准备用了 {:.1} 秒",
                preview.name,
                preview.game_version,
                preview
                    .loader
                    .as_deref()
                    .map(|l| format!(" · {l}"))
                    .unwrap_or_default(),
                preview.items.len(),
                linked_count,
                mb(default_bytes),
                started.elapsed().as_secs_f64()
            );
            for item in &preview.items {
                println!(
                    "  [{:?}] {}{}（{:.2} MB）{}",
                    item.group,
                    item.key,
                    if item.folder { "/" } else { "" },
                    mb(item.size),
                    if item.default_on { "" } else { " 默认不带" }
                );
            }
            if dry_run {
                return Ok(());
            }
            let world_keys: std::collections::HashSet<String> = world
                .into_iter()
                .map(|w| {
                    if w.starts_with("saves/") {
                        w
                    } else {
                        format!("saves/{w}")
                    }
                })
                .collect();
            let mut selected_keys: Vec<String> = Vec::new();
            for item in &preview.items {
                if item.group == ExportGroup::Worlds {
                    if world_keys.contains(&item.key) {
                        selected_keys.push(item.key.clone());
                    }
                    continue;
                }
                if item.is_content_file {
                    if item.default_on {
                        selected_keys.push(item.key.clone());
                    }
                    continue;
                }
                if no_entries {
                    continue;
                }
                if entry.is_empty() {
                    if item.default_on {
                        selected_keys.push(item.key.clone());
                    }
                } else if entry.iter().any(|prefix| {
                    item.key == *prefix || item.key.starts_with(&format!("{prefix}/"))
                }) {
                    selected_keys.push(item.key.clone());
                }
            }
            let options = export::ExportOptions {
                format: export_format,
                name: preview.name.clone(),
                version,
                author: None,
                summary: None,
                recommended_memory_mb: preview.recommended_memory_mb,
                selected_keys,
            };
            let started = Instant::now();
            let summary = tokio::task::spawn_blocking(move || {
                plan.write(
                    &options,
                    &out,
                    &tokio_util::sync::CancellationToken::new(),
                    |_| {},
                )
            })
            .await??;
            println!(
                "已导出 {}（外链 {} 项，内嵌 {} 项，{:.1} MB，{:.1} 秒）",
                summary.path.display(),
                summary.linked,
                summary.bundled,
                mb(summary.bytes as f64),
                started.elapsed().as_secs_f64()
            );
        }
        Command::Import {
            pack,
            game_dir,
            name,
            java,
            dry_run,
            downloads,
        } => {
            let game = game_dir_from(&game_dir)?;
            let options = ImportOptions {
                name,
                java,
                dry_run,
                downloads,
            };
            import_pack(&game, &pack, &options, cli.concurrency).await?;
        }
        Command::LinkScan { root } => {
            use launcher_core::external::root;
            let roots = match root {
                Some(path) => vec![path],
                None => root::discover(&[]),
            };
            for path in roots {
                let scanned = root::scan(&path)?;
                println!(
                    "{}（{}，分组「{}」）",
                    path.display(),
                    scanned.launcher.label(),
                    root::group_name(&path, scanned.launcher)
                );
                for v in &scanned.versions {
                    let isolated = v.game_dir != path;
                    println!(
                        "  {} · {}{} · {}",
                        v.folder,
                        v.game_version,
                        v.loader
                            .as_ref()
                            .map(|l| format!(" · {} {}", l.kind.label(), l.version))
                            .unwrap_or_default(),
                        if isolated { "隔离" } else { "不隔离" }
                    );
                }
                for (folder, reason) in &scanned.skipped {
                    println!("  （跳过 {folder}：{reason}）");
                }
            }
        }
        Command::ForeignList { folder } => {
            use launcher_core::external::foreign;
            let found = match folder {
                Some(path) => foreign::inspect_any(&path),
                None => foreign::known_instances(),
            };
            println!("{} 个实例", found.len());
            for i in found {
                println!(
                    "  {} · {} · {}{}",
                    i.launcher.label(),
                    i.name,
                    i.game_version,
                    i.loader
                        .as_ref()
                        .map(|l| format!(" · {} {}", l.kind.label(), l.version))
                        .unwrap_or_default()
                );
            }
        }
        Command::DropInspect { paths } => {
            use launcher_core::content::{bundle, dropped};
            let line = |found: dropped::Dropped, indent: &str| {
                println!(
                    "{indent}{}：{:?}{}{}{}{}",
                    found.name,
                    found.kind,
                    found
                        .problem
                        .map(|p| format!("（{p:?}）"))
                        .unwrap_or_default(),
                    found.title.map(|t| format!(" · {t}")).unwrap_or_default(),
                    found.version.map(|v| format!(" · {v}")).unwrap_or_default(),
                    if found.loaders.is_empty() {
                        String::new()
                    } else {
                        format!(" · 加载器 {}", found.loaders.join("/"))
                    },
                );
            };
            for path in paths {
                let found = dropped::inspect(&path);
                let is_bundle = found.kind == dropped::DropKind::Bundle;
                line(found, "");
                if !is_bundle {
                    continue;
                }
                // 一包东西：拆到临时文件夹，里面每一样再认一遍
                let dir = tempfile::tempdir()?;
                let started = Instant::now();
                match bundle::extract(&path, dir.path()) {
                    Ok(unpacked) => {
                        println!(
                            "  拆出 {} 样、另外 {} 个文件没拆，用时 {:.1} 秒",
                            unpacked.items.len(),
                            unpacked.skipped,
                            started.elapsed().as_secs_f64()
                        );
                        for item in &unpacked.items {
                            line(dropped::inspect(item), "  ");
                        }
                    }
                    Err(error) => println!("  拆不开：{error}"),
                }
            }
        }
        Command::Memory {
            instance: id,
            game_dir,
            memory,
        } => {
            use launcher_core::launch::memory;
            let gb = |mb: u32| f64::from(mb) / 1024.0;
            let Some(status) = memory::status() else {
                bail!("读不到这台电脑的内存情况");
            };
            println!(
                "总共 {:.1} GB，可用 {:.1} GB（任务管理器「性能 → 内存」里的「可用」），自动模式最多给 {:.1} GB",
                gb(status.total_mb),
                gb(status.available_mb),
                gb(status.auto_max_mb)
            );
            if let Some(id) = id {
                let game = game_dir_from(&game_dir)?;
                let found = instance::load(&game, &id)?;
                let dir = match &found {
                    Some(instance) => instance.game_dir(&game)?,
                    None => game.version_dir(&id)?,
                };
                let recommended = found.as_ref().and_then(|i| i.config.recommended_memory_mb);
                let config = found.as_ref().map(|i| &i.config);
                let choice = memory.map_or(
                    launcher_core::launch::MemoryChoice::Auto,
                    launcher_core::launch::MemoryChoice::Manual,
                );
                if let Some(check) = memory::check_for_instance(choice, &dir, recommended, config) {
                    println!(
                        "启动前检查（{}，{} 个模组{}）：想要 {:.1} GB，空得出 {:.1} GB → {}；少给的话给 {:.1} GB",
                        if check.auto { "自动" } else { "手动" },
                        check.mods,
                        if check.from_pack {
                            "，按整合包作者的推荐"
                        } else {
                            ""
                        },
                        gb(check.wanted_mb),
                        gb(check.spare_mb),
                        if check.enough { "够" } else { "不够" },
                        gb(check.fallback_mb)
                    );
                }
            }
            let started = Instant::now();
            let programs = memory::top_programs(8);
            println!(
                "占内存最多的带窗口程序（用时 {} 毫秒）：",
                started.elapsed().as_millis()
            );
            for program in programs {
                println!(
                    "  {:<40} 约 {:.1} GB（{} 个进程）",
                    program.name,
                    gb(program.memory_mb),
                    program.processes
                );
            }
        }
        Command::CaptureWindow { pid, out, focused } => {
            let started = Instant::now();
            let shot = if focused {
                launcher_core::capture::focused_window(pid)?
            } else {
                launcher_core::capture::any_window(pid)?
            };
            let Some(image) = shot else {
                println!("没截：找不到这个进程的窗口，或者它不在最前面、最小化了");
                return Ok(());
            };
            let took = started.elapsed();
            image.save(&out).context("保存截图失败")?;
            println!(
                "截好了：{} × {}，用时 {:.0} 毫秒，细节分 {:?}，存到 {}",
                image.width(),
                image.height(),
                took.as_secs_f64() * 1000.0,
                launcher_core::saves::cover::detail_score(&image),
                out.display()
            );
        }
        Command::Worlds {
            instance: id,
            game_dir,
            player_uuid,
        } => {
            let game = game_dir_from(&game_dir)?;
            let instance = instance::load(&game, &id)?.context("找不到这个实例")?;
            let dir = instance.game_dir(&game)?;
            let uuid = player_uuid.unwrap_or_default();
            let worlds = launcher_core::saves::list(&dir, &uuid);
            println!(
                "{} 个世界（Quick Play：{}）：",
                worlds.len(),
                if launcher_core::saves::supports_quick_play(&instance.config.game_version) {
                    "支持"
                } else {
                    "不支持"
                }
            );
            for w in &worlds {
                println!(
                    "  {} （文件夹 {}）第 {} 天 · {:?}{} · 版本 {} · 玩了 {} · 背景 {}",
                    w.name,
                    w.folder,
                    w.day,
                    w.game_mode,
                    if w.hardcore { " · 极限" } else { "" },
                    w.version.as_deref().unwrap_or("?"),
                    w.play_seconds
                        .map_or_else(|| "?".to_owned(), |s| format!("{:.1} 分钟", s / 60.0)),
                    w.image.as_ref().map_or_else(
                        || "无".to_owned(),
                        |i| format!("{:?} {}", i.kind, i.path.display())
                    )
                );
            }
        }
        Command::CopyInstance { from, to, game_dir } => {
            let game = game_dir_from(&game_dir)?;
            let options = instance::CopyOptions {
                name: to.clone(),
                id: to,
                include_worlds: false,
            };
            let copied = instance::copy(&game, &from, &options, &CancellationToken::new(), |_| {})?;
            println!("复制好了：{}", copied.id);
        }
        Command::ContentUpdate {
            instance: id,
            game_dir,
            dry_run,
        } => {
            use launcher_core::content::{ContentKind, InstanceContent};
            let game = game_dir_from(&game_dir)?;
            let found = instance::load(&game, &id)?.context("找不到这个实例")?;
            let content = InstanceContent::for_game(&game, found.game_dir(&game)?);
            let client = build_client()?;
            let curseforge =
                launcher_core::content::curseforge::CurseForge::from_env(client.clone());
            let loader = found.config.loader.as_ref().map(|l| l.kind.slug());
            let result = content
                .check_updates(
                    &client,
                    &curseforge,
                    ContentKind::Mod,
                    &found.config.game_version,
                    loader,
                )
                .await?;
            println!(
                "已检查 {} 项，暂时无法检查 {} 项",
                result.checked, result.unchecked
            );
            if result.lookup_failed {
                bail!("检查更新失败");
            }
            let updates = result.updates;
            println!("{} 个模组有更新：", updates.len());
            for u in &updates {
                println!(
                    "  {}  {} → {}",
                    u.title,
                    u.current_version.as_deref().unwrap_or("?"),
                    u.version_number
                );
            }
            if dry_run || updates.is_empty() {
                return Ok(());
            }
            let downloader = Downloader::new(client.clone(), cli.concurrency);
            let started = Instant::now();
            content
                .update(
                    &curseforge,
                    &downloader,
                    &updates,
                    None,
                    &CancellationToken::new(),
                    |_| {},
                )
                .await?;
            println!("更新好了，用时 {:.1} 秒", started.elapsed().as_secs_f64());
        }
        Command::ContentRecover {
            instance: id,
            game_dir,
        } => {
            use launcher_core::content::InstanceContent;
            let game = game_dir_from(&game_dir)?;
            let found = instance::load(&game, &id)?.context("找不到这个实例")?;
            let content = InstanceContent::for_game(&game, found.game_dir(&game)?);
            match content.recover().await? {
                Some(recovered) => println!("退回了上次没做完的「{}」", recovered.summary),
                None => println!("没有没做完的改动"),
            }
        }
        Command::ZhScan { dir } => zh_names::scan(&dir)?,
        Command::ZhNamesBuild {
            top,
            out,
            report,
            kinds,
            modrinth_only,
        } => {
            let parsed_kinds = zh_names::parse_kinds(&kinds)?;
            zh_names::build(top, &out, report.as_deref(), &parsed_kinds, modrinth_only).await?
        }
        Command::ServerStatus { address } => {
            use launcher_core::net::status::{self, ServerStatus};
            let started = std::time::Instant::now();
            if !address.contains(':') {
                match launcher_core::net::srv::lookup(&address).await {
                    Some(target) => println!("SRV：{}:{}", target.host, target.port),
                    None => println!("SRV：没有"),
                }
            }
            match status::ping(&address).await {
                ServerStatus::Online {
                    latency_ms,
                    players_online,
                    players_max,
                    version,
                    motd,
                    favicon,
                } => {
                    println!("在线：{players_online}/{players_max} 人，延迟 {latency_ms} 毫秒");
                    println!("版本：{}", version.unwrap_or_default());
                    println!("简介：{}", motd.replace('\n', " / "));
                    println!(
                        "图标：{}",
                        favicon.map_or("没有".to_owned(), |f| format!("{} 字", f.len()))
                    );
                }
                ServerStatus::Offline { reason } => println!("连不上：{reason:?}"),
            }
            println!("用时 {:.2} 秒", started.elapsed().as_secs_f64());
        }
        Command::Instances { game_dir } => {
            let game = game_dir_from(&game_dir)?;
            let instances = instance::list(&game);
            println!("{} 个实例：", instances.len());
            for i in &instances {
                let loader = i
                    .config
                    .loader
                    .as_ref()
                    .map(|l| format!("{} {}", l.kind.label(), l.version))
                    .unwrap_or_else(|| "原版".to_owned());
                let from = i
                    .config
                    .source
                    .as_ref()
                    .map(|s| format!("  来自整合包 {} {}", s.name, s.version))
                    .unwrap_or_default();
                println!(
                    "  {:<24} Minecraft {} · {loader}{from}",
                    i.id, i.config.game_version
                );
            }
        }
    }
    Ok(())
}
