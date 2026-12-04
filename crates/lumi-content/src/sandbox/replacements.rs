//! CC0 原创模组生态平替对照库（面向跨版本与跨加载器沙盒推演）。
//!
//! 全部数据均为开源社区公知兼容性映射与内置原版化说明，不依赖外站爬虫，零遥测。

use serde::Serialize;

/// 针对某款旧版本或跨加载器模组的生态平替建议。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ReplacementSuggestion {
    /// 命中的原模组标识或关键词（如 `optifine`、`rubidium`）
    pub matched_id: String,
    /// 推荐替代的 Modrinth 项目 Slug / 模组 ID 列表
    pub target_slugs: Vec<String>,
    /// 中文迁移说明
    pub note_zh: String,
    /// 英文迁移说明
    pub note_en: String,
    /// 若原版游戏自某版本起已内置该特性（无需再安装额外模组），标明起始 MC 版本
    pub builtin_since_mc: Option<String>,
}

struct Rule {
    triggers: &'static [&'static str],
    loaders: &'static [&'static str],
    targets: &'static [&'static str],
    builtin_since_mc: Option<&'static str>,
    note_zh: &'static str,
    note_en: &'static str,
}

const RULES: &[Rule] = &[
    Rule {
        triggers: &["optifine", "optifabric"],
        loaders: &["fabric", "quilt", "neoforge"],
        targets: &[
            "sodium",
            "iris",
            "continuity",
            "entity_model_features",
            "entity_texture_features",
        ],
        builtin_since_mc: None,
        note_zh: "OptiFine 在现代光影与多模组生态下常引发渲染冲突，建议拆分为 Sodium + Iris + Continuity + EMF/ETF。",
        note_en: "OptiFine conflicts with modern mod ecosystems; migrate to Sodium + Iris + Continuity + EMF/ETF.",
    },
    Rule {
        triggers: &["optifine"],
        loaders: &["forge"],
        targets: &["embeddium", "oculus", "entity_model_features"],
        builtin_since_mc: None,
        note_zh: "Forge 环境建议使用开源渲染组合 Embeddium + Oculus + EMF 替代 OptiFine。",
        note_en: "On Forge, replace OptiFine with the open-source stack Embeddium + Oculus + EMF.",
    },
    Rule {
        triggers: &["rubidium", "magnesium", "chlorine"],
        loaders: &["forge", "neoforge"],
        targets: &["embeddium"],
        builtin_since_mc: None,
        note_zh: "Rubidium / Magnesium 已由社区维护分支 Embeddium（及 NeoForge 1.21+ 原生 Sodium）接棒。",
        note_en: "Rubidium/Magnesium is superseded by Embeddium (or official Sodium on NeoForge 1.21+).",
    },
    Rule {
        triggers: &["oculus"],
        loaders: &["fabric", "quilt", "neoforge"],
        targets: &["iris"],
        builtin_since_mc: None,
        note_zh: "Fabric / Quilt 与 NeoForge 1.21+ 推荐直接使用上游正统光影加载器 Iris Shaders。",
        note_en: "Use upstream Iris Shaders on Fabric, Quilt, and NeoForge 1.21+.",
    },
    Rule {
        triggers: &["iris"],
        loaders: &["forge"],
        targets: &["oculus"],
        builtin_since_mc: None,
        note_zh: "Forge 环境（1.18–1.20.1）对应的 Iris 移植版本为 Oculus。",
        note_en: "Oculus is the Forge port of Iris Shaders for Minecraft 1.18–1.20.1.",
    },
    Rule {
        triggers: &["sodium"],
        loaders: &["forge"],
        targets: &["embeddium"],
        builtin_since_mc: None,
        note_zh: "旧版 Forge 无官方 Sodium 构建，建议使用兼容分支 Embeddium。",
        note_en: "Legacy Forge lacks official Sodium builds; use Embeddium instead.",
    },
    Rule {
        triggers: &["phosphor"],
        loaders: &[],
        targets: &["scalablelux", "starlight"],
        builtin_since_mc: Some("1.20"),
        note_zh: "Minecraft 1.20+ 已大幅重构原版光照引擎，通常不再需要 Phosphor（极限场景可选 ScalableLux）。",
        note_en: "Minecraft 1.20+ overhauled the vanilla lighting engine; Phosphor is obsolete (or try ScalableLux).",
    },
    Rule {
        triggers: &["starlight"],
        loaders: &[],
        targets: &[],
        builtin_since_mc: Some("1.20.5"),
        note_zh: "Minecraft 1.20.5+ 原版光照性能已接近最优，无需再挂载 Starlight。",
        note_en: "Minecraft 1.20.5+ ships near-optimal vanilla lighting; Starlight is generally unnecessary.",
    },
    Rule {
        triggers: &["lazydfu"],
        loaders: &[],
        targets: &[],
        builtin_since_mc: Some("1.19.4"),
        note_zh: "Minecraft 1.19.4+ 已原生惰性编译 DataFixerUpper，无需再装 LazyDFU。",
        note_en: "LazyDFU is redundant since Minecraft 1.19.4+, which fixed DFU startup overhead in vanilla.",
    },
    Rule {
        triggers: &["smoothboot"],
        loaders: &[],
        targets: &[],
        builtin_since_mc: Some("1.20.4"),
        note_zh: "现代 Java 21 与原版线程池改进已吸收 SmoothBoot 的主要收益。",
        note_en: "Modern Java 21 and vanilla worker pool improvements supersede SmoothBoot.",
    },
    Rule {
        triggers: &["betterfps"],
        loaders: &[],
        targets: &["ferritecore", "modernfix", "lithium"],
        builtin_since_mc: None,
        note_zh: "BetterFps 属于远古 MC 时代的优化包，现代版本请改用 FerriteCore + ModernFix + Lithium。",
        note_en: "Replace legacy BetterFps with FerriteCore + ModernFix + Lithium on modern versions.",
    },
    Rule {
        triggers: &["notenoughitems", "nei"],
        loaders: &[],
        targets: &["jei", "emi"],
        builtin_since_mc: None,
        note_zh: "NEI 已停止更新至现代 MC，建议迁移至 JEI 或 EMI 合成表浏览器。",
        note_en: "NotEnoughItems is legacy; migrate to JEI or EMI for modern Minecraft.",
    },
    Rule {
        triggers: &["laggoggles", "tickprofiler"],
        loaders: &[],
        targets: &["spark"],
        builtin_since_mc: None,
        note_zh: "现代性能火焰图与卡顿分析请使用 Spark。",
        note_en: "Use Spark for modern CPU/tick profiling instead of legacy profilers.",
    },
    Rule {
        triggers: &["modmenu"],
        loaders: &["forge", "neoforge"],
        targets: &["configured"],
        builtin_since_mc: None,
        note_zh: "NeoForge/Forge 自带模组列表页，搭配 Configured 可获得相似的图形化配置界面。",
        note_en: "NeoForge/Forge include a built-in mod menu; add Configured for GUI config editing.",
    },
];

/// 解析简单 `major.minor[.patch]` 版本元组用于判定是否已达到原版内置基准。
fn parse_mc_tuple(raw: &str) -> Option<(u32, u32, u32)> {
    let clean = raw.trim().split('-').next()?.trim();
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u32>().ok()?,
        None => 0,
    };
    Some((major, minor, patch))
}

fn target_reaches(target_mc: &str, since_mc: &str) -> bool {
    match (parse_mc_tuple(target_mc), parse_mc_tuple(since_mc)) {
        (Some(tgt), Some(min)) => tgt >= min,
        _ => false,
    }
}

/// 根据模组 ID、文件名与标题查找面向 `target_loader` + `target_game_version` 的生态平替方案。
pub fn find_replacement(
    mod_ids: &[String],
    file_name: &str,
    title: &str,
    target_loader: &str,
    target_game_version: &str,
) -> Option<ReplacementSuggestion> {
    let loader_norm = target_loader.trim().to_ascii_lowercase();
    let file_norm = file_name.trim().to_ascii_lowercase();
    let title_norm = title.trim().to_ascii_lowercase();

    for rule in RULES {
        if !rule.loaders.is_empty() && !rule.loaders.iter().any(|l| *l == loader_norm) {
            continue;
        }
        // NeoForge 1.21+ 已获官方 Sodium / Iris，不再把 Sodium/Iris 推荐回退到 Embeddium/Oculus
        if rule.triggers == ["rubidium", "magnesium", "chlorine"]
            && loader_norm == "neoforge"
            && target_reaches(target_game_version, "1.21")
        {
            // 对 Rubidium -> NeoForge 1.21+，优先推荐官方 Sodium
            if mod_ids
                .iter()
                .any(|id| rule.triggers.contains(&id.as_str()))
                || rule
                    .triggers
                    .iter()
                    .any(|kw| file_norm.contains(kw) || title_norm.contains(kw))
            {
                return Some(ReplacementSuggestion {
                    matched_id: rule.triggers[0].to_owned(),
                    target_slugs: vec!["sodium".to_owned(), "embeddium".to_owned()],
                    note_zh: "NeoForge 1.21+ 已推出官方 Sodium 支持，也可选择 Embeddium 替代 Rubidium。".to_owned(),
                    note_en: "NeoForge 1.21+ supports official Sodium or Embeddium as a Rubidium replacement.".to_owned(),
                    builtin_since_mc: None,
                });
            }
        }

        let matched = rule.triggers.iter().find(|trig| {
            mod_ids.iter().any(|id| id == *trig)
                || file_norm.contains(*trig)
                || title_norm.contains(*trig)
        });

        let Some(&matched_id) = matched else {
            continue;
        };

        if let Some(since_mc) = rule.builtin_since_mc
            && !target_reaches(target_game_version, since_mc)
        {
            continue;
        }

        return Some(ReplacementSuggestion {
            matched_id: matched_id.to_owned(),
            target_slugs: rule.targets.iter().map(|s| (*s).to_owned()).collect(),
            note_zh: rule.note_zh.to_owned(),
            note_en: rule.note_en.to_owned(),
            builtin_since_mc: rule.builtin_since_mc.map(str::to_owned),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::find_replacement;

    #[test]
    fn maps_optifine_to_sodium_iris_stack_on_fabric() {
        let hit = find_replacement(
            &["optifine".to_owned()],
            "OptiFine_HD.jar",
            "OptiFine",
            "fabric",
            "1.21.1",
        )
        .expect("should match optifine replacement");
        assert!(hit.target_slugs.contains(&"sodium".to_owned()));
        assert!(hit.target_slugs.contains(&"iris".to_owned()));
    }

    #[test]
    fn maps_rubidium_to_embeddium_on_forge_and_lazydfu_builtin() {
        let rub = find_replacement(&[], "rubidium-mc1.20.1.jar", "Rubidium", "forge", "1.20.1")
            .expect("rubidium replacement");
        assert_eq!(rub.target_slugs, vec!["embeddium".to_owned()]);

        let dfu = find_replacement(
            &["lazydfu".to_owned()],
            "lazydfu.jar",
            "LazyDFU",
            "fabric",
            "1.20.1",
        )
        .expect("lazydfu builtin since 1.19.4");
        assert_eq!(dfu.builtin_since_mc.as_deref(), Some("1.19.4"));
    }
}
