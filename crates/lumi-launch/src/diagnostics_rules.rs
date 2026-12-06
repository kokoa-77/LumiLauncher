//! 结构化游戏崩溃与异常日志诊断规则引擎。
//!
//! 从单次启动的报错、崩溃报告与游戏输出中剔除 JVM 类加载跟踪等噪音后，
//! 匹配具体故障规则并提取关键报错证据行与涉事模组/组件名。

use std::sync::LazyLock;

use lumi_foundation::redact::redact;
use regex::Regex;
use serde::Serialize;

use super::diagnostics::CrashKind;
use super::record::{LaunchOutcome, LaunchRecord};

/// 面向界面与诊断包的结构化故障诊断结论。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct CrashDiagnosis {
    pub kind: CrashKind,
    pub rule: Option<String>,
    pub summary: Option<String>,
    pub evidence: Option<String>,
    pub suspects: Vec<String>,
}

impl CrashDiagnosis {
    pub(crate) fn unknown(evidence: Option<String>) -> Self {
        Self {
            kind: CrashKind::Unknown,
            rule: None,
            summary: None,
            evidence,
            suspects: Vec::new(),
        }
    }
}

static CLASS_MAJOR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:unsupported class file major version|class file version)\s+(\d{2,3})").ok()
});
static MIXIN_MOD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:mixin prepare for mod|from mod|mixin apply for mod)\s+['`]?([a-z0-9_.\-]{2,64})['`]?")
        .ok()
});
static MIXIN_CFG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z0-9_.\-]+\.mixins\.json|mixins\.[a-z0-9_.\-]+\.json)\b").ok()
});
static FAILED_PREPARE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)failed to prepare\s+([a-z0-9_.\-]+)\s+(?:runtime|artifacts|for)").ok()
});
static JAR_NAME_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"([A-Za-z0-9_.\-\[\]（）\u{4e00}-\u{9fff} ]+\.(?:jar|litemod))").ok()
});

/// 兼容旧签名：仅返回崩溃大类。
pub fn classify(text: &str, error_code: Option<&str>) -> CrashKind {
    analyze(text, error_code, None).kind
}

/// 分析日志文本与启动上下文，返回带规则名、中文人话摘要、关键证据与涉事模组的完整结论。
pub fn analyze(
    text: &str,
    error_code: Option<&str>,
    record: Option<&LaunchRecord>,
) -> CrashDiagnosis {
    // 剔除 `-verbose:class` / `-Xlog:class+load` 打印的类加载跟踪行，防止误判 OOM / Error 等。
    let raw_lines: Vec<&str> = text
        .lines()
        .filter(|line| !super::log::is_jvm_class_load(line))
        .collect();
    let lower_lines: Vec<String> = raw_lines.iter().map(|l| l.to_ascii_lowercase()).collect();

    // 若日志存在致命崩溃段落标记（如 `A mod crashed on startup!` / Crash Report 头），
    // 优先在最后一处致命段落内定因，避免被启动早期已被加载器吞掉的非致命警告抢占。
    if let Some(anchor) = find_fatal_anchor(&lower_lines) {
        let mut anchored = analyze_slice(
            &raw_lines[anchor..],
            &lower_lines[anchor..],
            error_code,
            record,
            false,
        );
        if anchored.kind != CrashKind::Unknown || anchored.rule.is_some() {
            if anchored.rule.as_deref() == Some("asm_class_version") {
                let mut suspects = std::mem::take(&mut anchored.suspects);
                append_earlier_class_version_suspects(
                    &raw_lines[..anchor],
                    &lower_lines[..anchor],
                    &mut suspects,
                );
                let major = CLASS_MAJOR_RE.as_ref().and_then(|re| {
                    anchored
                        .evidence
                        .as_deref()
                        .and_then(|ev| re.captures(ev))
                        .and_then(|c| c.get(1))
                        .and_then(|m| m.as_str().parse::<u32>().ok())
                });
                anchored.summary = Some(build_class_major_summary(major, record, &suspects));
                anchored.suspects = suspects;
            }
            return anchored;
        }
    }

    analyze_slice(&raw_lines, &lower_lines, error_code, record, true)
}

fn find_fatal_anchor(lower_lines: &[String]) -> Option<usize> {
    const ANCHORS: &[&str] = &[
        "a mod crashed on startup!",
        "---- minecraft crash report ----",
        "#@!@# game crashed!",
        "a fatal error has been detected by the java runtime environment",
        "exception_access_violation",
        "exception in thread \"main\"",
        "an unrecoverable error",
        "fatal error",
    ];
    lower_lines
        .iter()
        .rposition(|l| ANCHORS.iter().any(|a| l.contains(a)))
}

fn append_earlier_class_version_suspects(
    earlier_raw: &[&str],
    earlier_lower: &[String],
    suspects: &mut Vec<String>,
) {
    if suspects.len() >= 3 {
        return;
    }
    const SIGNALS: &[&str] = &[
        "unsupported class file major version",
        "unsupportedclassversionerror",
        "compiled by a more recent version of the java runtime",
    ];
    for (idx, line) in earlier_lower.iter().enumerate() {
        if SIGNALS.iter().any(|s| line.contains(s)) {
            for extra in collect_context_suspects(earlier_raw, idx, 12) {
                push_suspect(suspects, &extra);
            }
            if suspects.len() >= 3 {
                break;
            }
        }
    }
}

fn analyze_slice(
    raw_lines: &[&str],
    lower_lines: &[String],
    error_code: Option<&str>,
    record: Option<&LaunchRecord>,
    allow_fallback_evidence: bool,
) -> CrashDiagnosis {
    let joined_lower = lower_lines.join("\n");

    let has_any = |signals: &[&str]| signals.iter().any(|s| joined_lower.contains(s));
    let find_idx = |signals: &[&str]| -> Option<usize> {
        lower_lines
            .iter()
            .position(|l| signals.iter().any(|s| l.contains(s)))
    };

    // 0. JVM / 显卡驱动底层原生崩溃（EXCEPTION_ACCESS_VIOLATION / hs_err Problematic frame）
    if let Some(idx) = find_idx(&[
        "exception_access_violation",
        "a fatal error has been detected by the java runtime environment",
        "sigsegv",
    ]) {
        let end = (idx + 24).min(raw_lines.len());
        let evidence_idx = (idx..end)
            .find(|&i| {
                lower_lines[i].contains("exception_access_violation")
                    || lower_lines[i].contains("problematic frame")
            })
            .unwrap_or(idx);
        let evidence = Some(clip_evidence(raw_lines[evidence_idx]));
        if let Some((vendor, dll)) = detect_gpu_driver_frame(&lower_lines[idx..end]) {
            return CrashDiagnosis {
                kind: CrashKind::Unknown,
                rule: Some("gpu_driver_crash".to_owned()),
                summary: Some(format!(
                    "检测到 {vendor} OpenGL 驱动原生崩溃（{dll}），常见于核显驱动不兼容着色器或系统将当前 Java 分配到了核显。建议在 Windows 图形设置中将当前 java.exe 设为高性能独显、更新显卡驱动，或在实例设置中改用版本推荐的 Java（如 Java 17 / Java 21）。"
                )),
                evidence,
                suspects: vec![dll.to_owned()],
            };
        }
        return CrashDiagnosis {
            kind: CrashKind::Unknown,
            rule: Some("jvm_native_crash".to_owned()),
            summary: Some(
                "检测到 JVM 底层原生崩溃（非模组 Java 异常），通常由显卡驱动、本地库或硬件超频不稳定引发。请检查报错证据或完整 hs_err 日志中的 Problematic frame。"
                    .to_owned(),
            ),
            evidence,
            suspects: Vec::new(),
        };
    }

    // 1. Java 字节码 / ASM ClassReader 主版本号不兼容（如 Java 26 下报 major 69/70）
    if let Some(idx) = find_idx(&[
        "unsupported class file major version",
        "unsupportedclassversionerror",
        "compiled by a more recent version of the java runtime",
    ]) {
        let major = extract_class_major(raw_lines, idx);
        let suspects = collect_context_suspects(raw_lines, idx, 25);
        let evidence = Some(clip_evidence(raw_lines[idx]));
        let summary = build_class_major_summary(major, record, &suspects);
        return CrashDiagnosis {
            kind: CrashKind::Java,
            rule: Some("asm_class_version".to_owned()),
            summary: Some(summary),
            evidence,
            suspects,
        };
    }

    // 2. LiteLoader / Mixin 运行时版本冲突（区分于字节码 major version 问题）
    let has_liteloader = record.is_some_and(|r| {
        r.auxiliary_loaders
            .iter()
            .any(|l| l.eq_ignore_ascii_case("LiteLoader"))
    });
    if let Some(idx) = find_idx(&[
        "unsupported mixin class version",
        "requires mixin",
        "mixin compatibility level",
    ]) {
        let mut suspects = collect_context_suspects(raw_lines, idx, 20);
        if has_liteloader && !suspects.iter().any(|s| s == "LiteLoader") {
            suspects.insert(0, "LiteLoader".to_owned());
            suspects.truncate(3);
        }
        let summary = if has_liteloader {
            "LiteLoader 自带较旧的 Mixin 运行时，与当前加载的现代 Mixin 模组版本冲突。请核对冲突模组或检查组件加载顺序。".to_owned()
        } else {
            "检测到 Mixin 运行时版本与模组要求不兼容，请检查涉事模组及加载器/Mixin 版本。"
                .to_owned()
        };
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("mixin_version_conflict".to_owned()),
            summary: Some(summary),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    if has_liteloader && let Some(idx) = find_idx(&["invalidmixinexception"]) {
        let mut suspects = collect_context_suspects(raw_lines, idx, 20);
        if !suspects.iter().any(|s| s == "LiteLoader") {
            suspects.insert(0, "LiteLoader".to_owned());
            suspects.truncate(3);
        }
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("mixin_version_conflict".to_owned()),
            summary: Some(
                "检测到 LiteLoader 环境下发生 Mixin 初始化失败，通常因 LiteLoader 内置旧版 Mixin 与部分模组自带 Mixin 冲突所致。"
                    .to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    // 3. Java 过旧 / 启动器未找到 Java / URLClassLoader 异常
    if error_code == Some("java.missing")
        || lower_lines
            .iter()
            .any(|l| l.contains("hard_dep") && l.contains("depends java @"))
        || has_any(&[
            "could not create the java virtual machine: java version",
            "cannot be cast to class java.net.urlclassloader",
            "appclassloader cannot be cast to",
        ])
    {
        let idx = find_idx(&[
            "depends java @",
            "could not create the java virtual machine",
            "cannot be cast to class java.net.urlclassloader",
            "appclassloader cannot be cast to",
        ]);
        let evidence = idx.map(|i| clip_evidence(raw_lines[i]));
        let summary = if joined_lower.contains("urlclassloader") {
            "检测到老版本 Forge / LaunchWrapper 无法在 Java 9 及以上版本运行（URLClassLoader 转换失败），请切换为 Java 8。".to_owned()
        } else {
            "当前选择的 Java 版本不满足游戏或加载器要求，请在实例设置中切换合适的 Java 版本。"
                .to_owned()
        };
        return CrashDiagnosis {
            kind: CrashKind::Java,
            rule: Some("java_runtime_incompatible".to_owned()),
            summary: Some(summary),
            evidence,
            suspects: Vec::new(),
        };
    }

    // 4. 内存溢出（OOM / GC 开销）
    if let Some(idx) = find_idx(&[
        "outofmemoryerror",
        "could not reserve enough space for",
        "insufficient memory for the java runtime environment",
        "native memory allocation (malloc) failed",
        "gc overhead limit exceeded",
    ]) {
        return CrashDiagnosis {
            kind: CrashKind::Memory,
            rule: Some("out_of_memory".to_owned()),
            summary: Some(
                "游戏在运行过程中耗尽了可用内存，建议检查实例分配的最大内存并关闭占用内存过高的后台程序。"
                    .to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects: Vec::new(),
        };
    }

    // 5. -javaagent 路径缺失（如特定模组自身注入参数无效）
    if has_any(&[
        "error opening zip file or jar manifest missing",
        "failed to find premain-class",
    ]) && let Some(idx) = find_idx(&[
        "error opening zip file or jar manifest missing",
        "failed to find premain-class",
        "-javaagent",
    ]) {
        let suspects = collect_context_suspects(raw_lines, idx, 8);
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("javaagent_missing".to_owned()),
            summary: Some(
                "启动或模组附带的 -javaagent 目标 JAR 文件不存在或无法打开，请检查相关核心模组文件或自定义 JVM 参数。"
                    .to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    // 6. 缺少前置模组
    if let Some(idx) = find_idx(&[
        "hard_dep_no_candidate",
        "missing or unsupported mandatory dependencies",
        "missing mandatory dependencies",
        "missingmods exception",
        "missingmodsexception",
        "missing dependencies:",
        "which is missing!",
        "which is missing.",
        "but it is missing",
        "但没有安装它",
    ]) && (joined_lower.contains("mod")
        || joined_lower.contains("模组")
        || joined_lower.contains("mandatory dependencies"))
    {
        let suspects = collect_context_suspects(raw_lines, idx, 10);
        return CrashDiagnosis {
            kind: CrashKind::Dependency,
            rule: Some("missing_dependency".to_owned()),
            summary: Some(
                "检测到缺少必需的前置模组或前置版本不匹配，请根据报错补齐依赖。".to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    // 7. 常规 Mixin 注入失败（非字节码版本问题）
    if let Some(idx) = find_idx(&[
        "invalidmixinexception",
        "mixinapplyerror",
        "mixintransformerexception",
        "mixin transformation failed",
        "critical injection failure",
    ]) {
        let suspects = collect_context_suspects(raw_lines, idx, 18);
        let summary = if suspects.is_empty() {
            "检测到模组 Mixin 字节码注入失败，通常是模组之间版本不匹配或相互冲突。".to_owned()
        } else {
            format!(
                "检测到与 {} 相关的 Mixin 注入失败，请检查其版本是否适配当前游戏和其余模组。",
                suspects.join(" / ")
            )
        };
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("mixin_apply_failed".to_owned()),
            summary: Some(summary),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    // 8. 模组间冲突 / 重复 ID
    if (joined_lower.contains("mod")
        || joined_lower.contains("模组")
        || joined_lower.contains("mixin"))
        && let Some(idx) = find_idx(&[
            "neg_hard_dep",
            "hard_break",
            "duplicatemodsfoundexception",
            "found duplicate mods",
            "duplicate mod id",
            "conflicts with",
            "incompatible with",
            "some of your mods are incompatible",
            "但存在匹配的版本",
            "模组冲突",
        ])
    {
        let suspects = collect_context_suspects(raw_lines, idx, 10);
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("mod_conflict".to_owned()),
            summary: Some("检测到存在相互冲突或重复安装的模组，请检查并调整冲突项。".to_owned()),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects,
        };
    }

    // 9. 资源包 / 配置文件 JSON 语法损坏
    if let Some(idx) = find_idx(&["malformedjsonexception", "jsonsyntaxexception"]) {
        return CrashDiagnosis {
            kind: CrashKind::Files,
            rule: Some("malformed_json".to_owned()),
            summary: Some(
                "读取 JSON 文件时遇到语法错误，请检查近期加入的资源包、数据包或损坏的模组配置文件。"
                    .to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects: Vec::new(),
        };
    }

    // 10. 0 模组未加载异常（排除 LiteLoader 自身 0 个 litemod 与 Forge 已载入其余模组的正常日志）
    let loader_loaded_other_mods = joined_lower.contains("forge mod loader has identified")
        || joined_lower.contains("successfully loaded");
    if !loader_loaded_other_mods
        && let Some(idx) = lower_lines.iter().position(|l| {
            !l.contains("liteloader")
                && (l.contains("discovered 0 total mod(s)") || l.contains("found 0 mods"))
        })
    {
        return CrashDiagnosis {
            kind: CrashKind::Conflict,
            rule: Some("zero_mods_discovered".to_owned()),
            summary: Some(
                "加载器在 mods 目录中未扫描到任何有效模组（Discovered 0 mods），请检查模组是否错放在子目录、未解压或扩展名有误。"
                    .to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects: Vec::new(),
        };
    }

    // 11. 客户端/依赖库 ZIP 损坏
    if error_code == Some("install.files_invalid")
        || has_any(&[
            "invalid or corrupt jarfile",
            "could not find or load main class net.minecraft.client.main.main",
        ])
        || (has_any(&[
            "zip end header not found",
            "invalid loc header",
            "zip file is empty",
        ]) && lower_lines
            .iter()
            .any(|l| l.contains(".jar") && has_game_file_path(l)))
    {
        let idx = find_idx(&[
            "invalid or corrupt jarfile",
            "could not find or load main class",
            "zip end header not found",
            "invalid loc header",
            "zip file is empty",
        ]);
        return CrashDiagnosis {
            kind: CrashKind::Files,
            rule: Some("corrupt_files".to_owned()),
            summary: Some(
                "检测到游戏客户端或依赖库文件缺失/损坏，建议执行修复游戏文件。".to_owned(),
            ),
            evidence: idx.map(|i| clip_evidence(raw_lines[i])),
            suspects: Vec::new(),
        };
    }

    // 12. Quick Play 直达导致模组初始化崩溃
    if let Some(idx) = find_idx(&[
        "net.minecraft.client.quickplay.quickplay.joinsingleplayerworld",
        "net.minecraft.client.quickplay.quickplay.joinmultiplayerworld",
        "net.minecraft.client.quickplay.quickplay.joinrealmsworld",
        "net.minecraft.client.quickplay.quickplay.connect",
    ]) {
        return CrashDiagnosis {
            kind: CrashKind::QuickPlay,
            rule: Some("quick_play_crash".to_owned()),
            summary: Some(
                "跳过主菜单直达存档或服务器时触发异常，建议改用常规启动后再进入世界。".to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects: Vec::new(),
        };
    }
    if record.is_some_and(|r| r.quick_play.is_some() && !r.reached_world)
        && joined_lower.contains("quickplay")
    {
        let idx = find_idx(&["quickplay"]);
        return CrashDiagnosis {
            kind: CrashKind::QuickPlay,
            rule: Some("quick_play_crash".to_owned()),
            summary: Some("跳过主菜单直达世界时启动中断，建议改用常规启动。".to_owned()),
            evidence: idx.map(|i| clip_evidence(raw_lines[i])),
            suspects: Vec::new(),
        };
    }

    // 13. 启动期网络超时 / 解析失败（忽略 Can't ping 服务器列表提示）
    if let Some(idx) = lower_lines.iter().position(|l| {
        !l.contains("can't ping")
            && (l.contains("sockettimeoutexception")
                || l.contains("unknownhostexception")
                || l.contains("connectexception"))
    }) {
        return CrashDiagnosis {
            kind: CrashKind::Unknown,
            rule: Some("network_timeout".to_owned()),
            summary: Some(
                "检测到网络连接超时或主机解析失败，请检查当前网络连通性或代理设置。".to_owned(),
            ),
            evidence: Some(clip_evidence(raw_lines[idx])),
            suspects: Vec::new(),
        };
    }

    let fallback_evidence = if allow_fallback_evidence {
        raw_lines
            .iter()
            .rev()
            .find(|line| {
                let l = line.to_ascii_lowercase();
                (l.contains("[/error]") || l.contains("/error]") || l.contains("/fatal]"))
                    && !l.contains("exception in thread \"thread-0\"")
            })
            .map(|l| clip_evidence(l))
    } else {
        None
    };

    CrashDiagnosis::unknown(fallback_evidence)
}

pub(crate) fn is_actionable_record(record: &LaunchRecord) -> bool {
    matches!(
        record.outcome,
        LaunchOutcome::Failed | LaunchOutcome::Crashed
    ) && !(record.exit_code == Some(0) && record.outcome != LaunchOutcome::Crashed)
}

fn detect_gpu_driver_frame(window_lower: &[String]) -> Option<(&'static str, &'static str)> {
    const KNOWN_DRIVER_FRAMES: &[(&str, &str)] = &[
        ("igxelpicd64.dll", "Intel 核显"),
        ("ig9icd64.dll", "Intel 核显"),
        ("ig75icd64.dll", "Intel 核显"),
        ("ig11icd64.dll", "Intel 核显"),
        ("igdgmm64.dll", "Intel 核显"),
        ("atio6axx.dll", "AMD 显卡"),
        ("amdvlk64.dll", "AMD 显卡"),
        ("amdocl64.dll", "AMD 显卡"),
        ("nvoglv64.dll", "NVIDIA 显卡"),
        ("nvwgf2umx.dll", "NVIDIA 显卡"),
    ];
    for line in window_lower {
        for &(dll, vendor) in KNOWN_DRIVER_FRAMES {
            if line.contains(dll) {
                return Some((vendor, dll));
            }
        }
    }
    None
}

fn has_game_file_path(line: &str) -> bool {
    ["libraries", "versions", "assets"].iter().any(|folder| {
        line.contains(&format!("/{folder}/")) || line.contains(&format!("\\{folder}\\"))
    })
}

fn clip_evidence(raw: &str) -> String {
    let cleaned = redact(raw).trim().to_owned();
    let mut chars = cleaned.chars();
    let clipped: String = chars.by_ref().take(240).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

fn extract_class_major(lines: &[&str], hit_idx: usize) -> Option<u32> {
    let re = CLASS_MAJOR_RE.as_ref()?;
    let end = (hit_idx + 4).min(lines.len());
    for line in &lines[hit_idx..end] {
        if let Some(cap) = re.captures(line)
            && let Some(num) = cap.get(1)
            && let Ok(val) = num.as_str().parse::<u32>()
        {
            return Some(val);
        }
    }
    None
}

fn push_suspect(out: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    let lower_trimmed = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || matches!(
            lower_trimmed.as_str(),
            "fabric" | "forge" | "neoforge" | "minecraft" | "java"
        )
    {
        return;
    }
    if out.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
        return;
    }
    if let Some(stem) = lower_trimmed
        .strip_suffix(".jar")
        .or_else(|| lower_trimmed.strip_suffix(".litemod"))
    {
        let dup_of_mod = out.iter().any(|existing| {
            let ex = existing.to_ascii_lowercase();
            stem == ex
                || stem
                    .strip_prefix(&ex)
                    .is_some_and(|rest| rest.starts_with(['-', '_', '.', ' ']))
        });
        if dup_of_mod {
            return;
        }
    } else if let Some(pos) = out.iter().position(|existing| {
        let ex_lower = existing.to_ascii_lowercase();
        ex_lower
            .strip_suffix(".jar")
            .or_else(|| ex_lower.strip_suffix(".litemod"))
            .is_some_and(|stem| {
                stem == lower_trimmed
                    || stem
                        .strip_prefix(&lower_trimmed)
                        .is_some_and(|rest| rest.starts_with(['-', '_', '.', ' ']))
            })
    }) {
        out[pos] = trimmed.to_owned();
        return;
    }
    if out.len() < 3 {
        out.push(trimmed.to_owned());
    }
}

/// 把行里的 `%XX` 还原成原字符；还原后不是合法 UTF-8 时原样返回（宁可不还原，也不改坏）。
fn percent_decode_utf8(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains('%') {
        return std::borrow::Cow::Borrowed(line);
    }
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| {
            char::from(b)
                .to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
        };
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    match String::from_utf8(out) {
        Ok(decoded) => std::borrow::Cow::Owned(decoded),
        Err(_) => std::borrow::Cow::Borrowed(line),
    }
}

/// 栈行写成 `~[文件名.jar#…]`，开头的 `[` 属于栈行格式；文件名自己带的方括号是成对的，只去掉多出来的开头 `[`。
fn strip_stray_open_brackets(name: &str) -> &str {
    let mut name = name;
    while name.starts_with('[') && name.matches('[').count() > name.matches(']').count() {
        name = name[1..].trim_start();
    }
    name
}

fn collect_context_suspects(lines: &[&str], hit_idx: usize, window_before: usize) -> Vec<String> {
    let start = hit_idx.saturating_sub(window_before);
    let end = (hit_idx + 6).min(lines.len());
    let mut out: Vec<String> = Vec::new();

    // 从命中的这一行往回扫描最近的线索优先收集，提高准确性
    for raw_line in lines[start..end].iter().rev() {
        // 带中文方括号的文件名会被写成 `%5B…%5D%20…`，先还原成原文件名再找
        let line = &*percent_decode_utf8(raw_line);
        if let Some(re) = MIXIN_MOD_RE.as_ref() {
            for cap in re.captures_iter(line) {
                if let Some(m) = cap.get(1) {
                    push_suspect(&mut out, m.as_str());
                }
            }
        }
        if let Some(re) = FAILED_PREPARE_RE.as_ref() {
            for cap in re.captures_iter(line) {
                if let Some(m) = cap.get(1) {
                    push_suspect(&mut out, m.as_str());
                }
            }
        }
        if let Some(re) = MIXIN_CFG_RE.as_ref() {
            for cap in re.captures_iter(line) {
                if let Some(m) = cap.get(1) {
                    let cfg = m.as_str();
                    let stem = cfg.strip_suffix(".mixins.json").or_else(|| {
                        cfg.strip_prefix("mixins.")
                            .and_then(|s| s.strip_suffix(".json"))
                    });
                    if stem.is_some_and(|s| out.iter().any(|x| x.eq_ignore_ascii_case(s))) {
                        continue;
                    }
                    push_suspect(&mut out, cfg);
                }
            }
        }
        if let Some(re) = JAR_NAME_RE.as_ref() {
            for cap in re.captures_iter(line) {
                if let Some(m) = cap.get(1) {
                    let name = strip_stray_open_brackets(m.as_str().trim());
                    if !name.to_ascii_lowercase().starts_with("sponge-mixin") {
                        push_suspect(&mut out, name);
                    }
                }
            }
        }
        if out.len() >= 3 {
            break;
        }
    }
    out
}

fn build_class_major_summary(
    major: Option<u32>,
    record: Option<&LaunchRecord>,
    suspects: &[String],
) -> String {
    let target_java = major.map(|m| m.saturating_sub(44));
    let actual_java = record
        .and_then(|r| r.java_version.as_deref())
        .and_then(lumi_meta::range::parse_java_major);
    let suspect_note = if suspects.is_empty() {
        String::new()
    } else {
        format!("（涉及：{}）", suspects.join("、"))
    };

    match (major, target_java, actual_java) {
        (Some(m), Some(target), Some(actual)) if target > actual => format!(
            "当前使用的 Java {actual} 过旧，无法读取需要 Java {target}（class major {m}）的类文件{suspect_note}，请切换为 Java {target} 或更高版本。"
        ),
        (Some(m), Some(target), Some(actual)) => format!(
            "当前选用 Java {actual}，加载器或模组内置字节码工具不支持 class major {m}（Java {target}）的类文件{suspect_note}。建议改用版本推荐的 Java（如 Java 21 或 Java 17），或更新/排查涉事模组。"
        ),
        (Some(m), Some(target), None) => format!(
            "检测到 Java 字节码版本不兼容（class major {m}，对应 Java {target}）{suspect_note}，请检查实例选用的 Java 版本与涉事模组。"
        ),
        _ => format!(
            "检测到 Java 类文件字节码版本不兼容{suspect_note}，请在实例设置中更换匹配的 Java 版本。"
        ),
    }
}
