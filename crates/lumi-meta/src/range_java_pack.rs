//! Java 主版本区间集合与资源包 `pack_format` 规范引擎（由 `crate::range` 统一导出）。

use lumi_foundation::parse_release_version;

const JAVA_MIN_MAJOR: u32 = 6;
const JAVA_MAX_MAJOR: u32 = 99;

/// 解析 Java 主版本号（`1.8.0_381` → `8`、`21.0.7` → `21`、`26.0.2.1` → `26`、`25-ea` → `25`）。
pub fn parse_java_major(raw: &str) -> Option<u32> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = s.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    let major = if first == 1 {
        parts.next()?.parse().ok()?
    } else {
        first
    };
    (JAVA_MIN_MAJOR..=JAVA_MAX_MAJOR)
        .contains(&major)
        .then_some(major)
}

/// 有限不相交整数闭区间并集表示的 Java 主版本兼容集合（如 `[8, 8]`、`[17, 25]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaVersionSet {
    ranges: Vec<(u32, u32)>,
}

impl JavaVersionSet {
    pub fn empty() -> Self {
        Self { ranges: Vec::new() }
    }

    pub fn any() -> Self {
        Self {
            ranges: vec![(JAVA_MIN_MAJOR, JAVA_MAX_MAJOR)],
        }
    }

    pub fn exact(major: u32) -> Self {
        Self::canonicalize(vec![(major, major)])
    }

    pub fn at_least(min: u32) -> Self {
        Self::canonicalize(vec![(min, JAVA_MAX_MAJOR)])
    }

    pub fn range(min: u32, max: u32) -> Self {
        Self::canonicalize(vec![(min, max)])
    }

    pub fn from_majors(majors: &[u32]) -> Self {
        let raw: Vec<(u32, u32)> = majors
            .iter()
            .copied()
            .filter(|m| (JAVA_MIN_MAJOR..=JAVA_MAX_MAJOR).contains(m))
            .map(|m| (m, m))
            .collect();
        Self::canonicalize(raw)
    }

    fn canonicalize(mut raw: Vec<(u32, u32)>) -> Self {
        raw.retain(|(lo, hi)| lo <= hi && *hi >= JAVA_MIN_MAJOR && *lo <= JAVA_MAX_MAJOR);
        for (lo, hi) in &mut raw {
            *lo = (*lo).max(JAVA_MIN_MAJOR);
            *hi = (*hi).min(JAVA_MAX_MAJOR);
        }
        raw.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(raw.len());
        for (lo, hi) in raw {
            if let Some(last) = merged.last_mut()
                && lo <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(hi);
                continue;
            }
            merged.push((lo, hi));
        }
        Self { ranges: merged }
    }

    pub fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn is_any(&self) -> bool {
        self.ranges == [(JAVA_MIN_MAJOR, JAVA_MAX_MAJOR)]
    }

    pub fn contains(&self, major: u32) -> bool {
        self.ranges
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&major))
    }

    pub fn min_major(&self) -> Option<u32> {
        self.ranges
            .first()
            .map(|&(lo, _)| lo)
            .filter(|&lo| lo > JAVA_MIN_MAJOR)
    }

    pub fn max_major(&self) -> Option<u32> {
        self.ranges
            .last()
            .map(|&(_, hi)| hi)
            .filter(|&hi| hi < JAVA_MAX_MAJOR)
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut all = self.ranges.clone();
        all.extend_from_slice(&other.ranges);
        Self::canonicalize(all)
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut out = Vec::new();
        for &(a_lo, a_hi) in &self.ranges {
            for &(b_lo, b_hi) in &other.ranges {
                let lo = a_lo.max(b_lo);
                let hi = a_hi.min(b_hi);
                if lo <= hi {
                    out.push((lo, hi));
                }
            }
        }
        Self::canonicalize(out)
    }

    pub fn format_human(&self) -> String {
        if self.ranges.is_empty() {
            return "∅".to_owned();
        }
        self.ranges
            .iter()
            .map(|&(lo, hi)| {
                if lo == hi {
                    format!("Java {lo}")
                } else if hi == JAVA_MAX_MAJOR {
                    format!("Java {lo}+")
                } else {
                    format!("Java {lo}–{hi}")
                }
            })
            .collect::<Vec<_>>()
            .join(" / ")
    }

    /// 解析 Java 版本约束字符串（同时兼容 Maven 区间如 `[8, 8]` / `[17,25]` 与 SemVer 如 `>=21 <26`）。
    pub fn parse_spec(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed == "*" {
            return Some(Self::any());
        }
        if trimmed.starts_with('[') || trimmed.starts_with('(') {
            return parse_java_maven_spec(trimmed);
        }
        let mut out = Self::empty();
        let mut any_branch = false;
        for branch in trimmed.split("||") {
            let branch = branch.trim();
            if branch.is_empty() {
                continue;
            }
            let mut branch_set = Self::any();
            let mut had = false;
            for token in branch.split_whitespace() {
                let tok_set = parse_java_token(token)?;
                branch_set = branch_set.intersect(&tok_set);
                had = true;
            }
            if had {
                out = out.union(&branch_set);
                any_branch = true;
            }
        }
        any_branch.then_some(out)
    }

    pub fn parse_fabric_json(val: &serde_json::Value) -> Option<Self> {
        if let Some(s) = val.as_str() {
            return Self::parse_spec(s);
        }
        if let Some(arr) = val.as_array() {
            if arr.is_empty() {
                return None;
            }
            let mut out = Self::empty();
            let mut ok = false;
            for item in arr {
                if let Some(sub) = item.as_str().and_then(Self::parse_spec) {
                    out = out.union(&sub);
                    ok = true;
                }
            }
            return ok.then_some(out);
        }
        None
    }
}

fn parse_java_token(token: &str) -> Option<JavaVersionSet> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if matches!(t, "*" | "x" | "X") {
        return Some(JavaVersionSet::any());
    }
    if let Some(rest) = t.strip_prefix(">=") {
        return parse_java_major(rest).map(JavaVersionSet::at_least);
    }
    if let Some(rest) = t.strip_prefix('>') {
        return parse_java_major(rest).map(|m| JavaVersionSet::at_least(m.saturating_add(1)));
    }
    if let Some(rest) = t.strip_prefix("<=") {
        return parse_java_major(rest).map(|m| JavaVersionSet::range(JAVA_MIN_MAJOR, m));
    }
    if let Some(rest) = t.strip_prefix('<') {
        return parse_java_major(rest)
            .map(|m| JavaVersionSet::range(JAVA_MIN_MAJOR, m.saturating_sub(1)));
    }
    if let Some(rest) = t
        .strip_prefix('=')
        .or_else(|| t.strip_prefix('^'))
        .or_else(|| t.strip_prefix('~'))
    {
        return parse_java_major(rest).map(JavaVersionSet::exact);
    }
    if let Some(rest) = t.strip_prefix('!') {
        return parse_java_major(rest).map(|m| {
            let below = JavaVersionSet::range(JAVA_MIN_MAJOR, m.saturating_sub(1));
            let above = JavaVersionSet::at_least(m.saturating_add(1));
            below.union(&above)
        });
    }
    parse_java_major(t).map(JavaVersionSet::exact)
}

fn parse_java_maven_spec(spec: &str) -> Option<JavaVersionSet> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (idx, ch) in spec.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(spec[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(spec[start..].trim());
    if depth != 0 {
        return None;
    }
    let mut out = JavaVersionSet::empty();
    let mut had = false;
    for clause in parts {
        if clause.len() < 2
            || !(clause.starts_with('[') || clause.starts_with('('))
            || !(clause.ends_with(']') || clause.ends_with(')'))
        {
            return None;
        }
        let lo_incl = clause.starts_with('[');
        let hi_incl = clause.ends_with(']');
        let inner = &clause[1..clause.len() - 1];
        let (lo, hi) = if let Some((left, right)) = inner.split_once(',') {
            let l = left.trim();
            let r = right.trim();
            let lo = if l.is_empty() {
                JAVA_MIN_MAJOR
            } else {
                let m = parse_java_major(l)?;
                if lo_incl { m } else { m.saturating_add(1) }
            };
            let hi = if r.is_empty() {
                JAVA_MAX_MAJOR
            } else {
                let m = parse_java_major(r)?;
                if hi_incl { m } else { m.saturating_sub(1) }
            };
            (lo, hi)
        } else {
            if !lo_incl || !hi_incl {
                return None;
            }
            let m = parse_java_major(inner)?;
            (m, m)
        };
        out = out.union(&JavaVersionSet::range(lo, hi));
        had = true;
    }
    had.then_some(out)
}

/// 判断某个 Java 主版本是否为 LTS（8 / 11 / 17 起每 4 个大版本一个 LTS：17、21、25、29……）。
pub fn is_java_lts(major: u32) -> bool {
    matches!(major, 8 | 11) || (major >= 17 && (major - 17).is_multiple_of(4))
}

/// 返回严格大于 `major` 的下一个 Java LTS 主版本。
pub fn next_java_lts(major: u32) -> u32 {
    if major < 8 {
        8
    } else if major < 11 {
        11
    } else if major < 17 {
        17
    } else {
        major + (4 - (major - 17) % 4)
    }
}

/// 二维资源包格式版本 `(major, minor)`（支持 MC 1.21.9–1.21.11 的 `[major, minor]`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackFormatVersion(pub u32, pub u32);

/// 资源包兼容范围规格（覆盖旧版 `pack_format`、`supported_formats` 及新版 `min_format` / `max_format`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFormatSpec {
    pub min: Option<PackFormatVersion>,
    pub max: Option<PackFormatVersion>,
    pub legacy_format: Option<u32>,
}

impl PackFormatSpec {
    pub fn parse_mcmeta(pack_obj: &serde_json::Value) -> Option<Self> {
        let legacy_format = pack_obj
            .get("pack_format")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        let min_fmt = pack_obj
            .get("min_format")
            .and_then(|v| parse_pack_bound(v, false));
        let max_fmt = pack_obj
            .get("max_format")
            .and_then(|v| parse_pack_bound(v, true));

        let (min, max) = if min_fmt.is_some() || max_fmt.is_some() {
            (min_fmt, max_fmt)
        } else if let Some(sf) = pack_obj.get("supported_formats") {
            if let Some(single) = sf.as_u64().and_then(|n| u32::try_from(n).ok()) {
                (
                    Some(PackFormatVersion(single, 0)),
                    Some(PackFormatVersion(single, u32::MAX)),
                )
            } else if let Some(arr) = sf.as_array()
                && arr.len() >= 2
            {
                let lo = arr[0]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .map(|m| PackFormatVersion(m, 0));
                let hi = arr[1]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .map(|m| PackFormatVersion(m, u32::MAX));
                (lo, hi)
            } else if let Some(obj) = sf.as_object() {
                let lo = obj
                    .get("min_inclusive")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .map(|m| PackFormatVersion(m, 0));
                let hi = obj
                    .get("max_inclusive")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .map(|m| PackFormatVersion(m, u32::MAX));
                (lo, hi)
            } else {
                (None, None)
            }
        } else {
            let fmt = legacy_format?;
            (
                Some(PackFormatVersion(fmt, 0)),
                Some(PackFormatVersion(fmt, u32::MAX)),
            )
        };

        Some(Self {
            min,
            max,
            legacy_format,
        })
    }

    pub fn primary_major(&self) -> Option<u32> {
        self.legacy_format
            .or_else(|| self.max.map(|v| v.0))
            .or_else(|| self.min.map(|v| v.0))
    }

    pub fn matches(&self, expected: PackFormatVersion) -> bool {
        let lo_ok = self.min.is_none_or(|lo| expected >= lo);
        let hi_ok = self.max.is_none_or(|hi| expected <= hi);
        (self.min.is_some() || self.max.is_some()) && lo_ok && hi_ok
    }
}

fn parse_pack_bound(val: &serde_json::Value, is_upper: bool) -> Option<PackFormatVersion> {
    if let Some(n) = val.as_u64().and_then(|n| u32::try_from(n).ok()) {
        return Some(PackFormatVersion(n, if is_upper { u32::MAX } else { 0 }));
    }
    if let Some(arr) = val.as_array()
        && let Some(major) = arr
            .first()
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    {
        let minor = arr
            .get(1)
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        return Some(PackFormatVersion(major, minor));
    }
    None
}

fn parse_u32_field(val: &serde_json::Value) -> Option<u32> {
    val.as_u64().and_then(|n| u32::try_from(n).ok())
}

/// 从客户端 JAR 内嵌的 `version.json` 字节流中读取资源包兼容格式版本（支持单值、数组、对象与 `resource_major`/`resource_minor` 形态）。
pub fn parse_resource_pack_format_from_version_json(bytes: &[u8]) -> Option<PackFormatVersion> {
    let clean = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let root: serde_json::Value = serde_json::from_slice(clean).ok()?;
    let pv = root.get("pack_version")?;
    if let Some(major) = pv.get("resource_major").and_then(parse_u32_field) {
        let minor = pv
            .get("resource_minor")
            .and_then(parse_u32_field)
            .unwrap_or(0);
        return Some(PackFormatVersion(major, minor));
    }
    let res = pv.get("resource")?;
    if let Some(major) = parse_u32_field(res) {
        return Some(PackFormatVersion(major, 0));
    }
    if let Some(arr) = res.as_array()
        && let Some(major) = arr.first().and_then(parse_u32_field)
    {
        let minor = arr.get(1).and_then(parse_u32_field).unwrap_or(0);
        return Some(PackFormatVersion(major, minor));
    }
    if let Some(major) = res.get("major").and_then(parse_u32_field) {
        let minor = res.get("minor").and_then(parse_u32_field).unwrap_or(0);
        return Some(PackFormatVersion(major, minor));
    }
    None
}

/// 精确映射已知 Minecraft Java 版的资源包 `pack_format` 基准（供无客户端 JAR 时的离线回退；未知未来版本返回 `None`）。
pub fn expected_resource_pack_format(game_version: &str) -> Option<PackFormatVersion> {
    let base = game_version
        .trim()
        .split(['-', '+', '_'])
        .next()
        .unwrap_or(game_version.trim());
    let (major, minor, patch) = parse_release_version(base)?;
    if major == 26 {
        let fmt_major = match minor {
            1 => 84,
            2 => 88,
            3 => 97,
            4 => 104,
            _ => return None,
        };
        return Some(PackFormatVersion(fmt_major, 0));
    }
    if major != 1 {
        return None;
    }
    let fmt_major = match (minor, patch) {
        (21, p) if p >= 11 => 75,
        (21, 9..=10) => 69,
        (21, 7..=8) => 64,
        (21, 6) => 63,
        (21, 5) => 55,
        (21, 4) => 46,
        (21, 2..=3) => 42,
        (21, 0..=1) => 34,
        (20, 5..=6) => 32,
        (20, 3..=4) => 22,
        (20, 2) => 18,
        (20, 0..=1) => 15,
        (19, 4) => 13,
        (19, 3) => 12,
        (19, 0..=2) => 9,
        (18, _) => 8,
        (17, _) => 7,
        (16, 2..) => 6,
        (16, 0..=1) | (15, _) => 5,
        (13 | 14, _) => 4,
        (11 | 12, _) => 3,
        (9 | 10, _) => 2,
        (6..=8, _) => 1,
        _ => return None,
    };
    Some(PackFormatVersion(fmt_major, 0))
}
