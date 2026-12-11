//! 规范型版本区间代数（`VersionSet`）、Java 版本区间（`JavaVersionSet`）与资源包格式区间（`PackFormatSpec`）。
//!
//! 将 Maven `VersionRange`（Forge / NeoForge）与 Extended SemVer（Fabric / Quilt）
//! 统一归一化为有序、两两不相交的区间并集，支持交集、并集、补集、成员判定与人话输出。

#[path = "range_java_pack.rs"]
mod java_pack;

use std::cmp::Ordering;
use std::fmt;

pub use java_pack::{
    JavaVersionSet, PackFormatSpec, PackFormatVersion, expected_resource_pack_format, is_java_lts,
    next_java_lts, parse_java_major, parse_resource_pack_format_from_version_json,
};

use crate::maven::compare_version;

/// 带全序语义的版本号包装（比较委托 `crate::maven::compare_version`）。
#[derive(Debug, Clone, Eq)]
pub struct Version(pub String);

impl Version {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into().trim().to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        compare_version(&self.0, &other.0) == Ordering::Equal
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_version(&self.0, &other.0)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    Unbounded,
    Included(Version),
    Excluded(Version),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInterval {
    pub lower: Bound,
    pub upper: Bound,
}

impl VersionInterval {
    pub fn contains(&self, ver: &Version) -> bool {
        let lo_ok = match &self.lower {
            Bound::Unbounded => true,
            Bound::Included(v) => compare_version(&ver.0, &v.0) != Ordering::Less,
            Bound::Excluded(v) => compare_version(&ver.0, &v.0) == Ordering::Greater,
        };
        let hi_ok = match &self.upper {
            Bound::Unbounded => true,
            Bound::Included(v) => compare_version(&ver.0, &v.0) != Ordering::Greater,
            Bound::Excluded(v) => compare_version(&ver.0, &v.0) == Ordering::Less,
        };
        lo_ok && hi_ok
    }

    fn is_valid(&self) -> bool {
        match (&self.lower, &self.upper) {
            (Bound::Included(a), Bound::Included(b)) => {
                compare_version(&a.0, &b.0) != Ordering::Greater
            }
            (Bound::Included(a), Bound::Excluded(b))
            | (Bound::Excluded(a), Bound::Included(b))
            | (Bound::Excluded(a), Bound::Excluded(b)) => {
                compare_version(&a.0, &b.0) == Ordering::Less
            }
            _ => true,
        }
    }
}

/// 规范型版本集合：有序、两两不相交、非空闭/开混合 [`VersionInterval`] 的并集。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionSet {
    intervals: Vec<VersionInterval>,
}

impl fmt::Display for VersionSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_human())
    }
}

impl VersionSet {
    pub fn empty() -> Self {
        Self {
            intervals: Vec::new(),
        }
    }

    pub fn any() -> Self {
        Self {
            intervals: vec![VersionInterval {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
            }],
        }
    }

    pub fn exact(ver: &str) -> Self {
        let v = Version::new(ver);
        if v.0.is_empty() {
            return Self::empty();
        }
        Self {
            intervals: vec![VersionInterval {
                lower: Bound::Included(v.clone()),
                upper: Bound::Included(v),
            }],
        }
    }

    pub fn from_intervals(raw: Vec<VersionInterval>) -> Self {
        let mut valid: Vec<VersionInterval> =
            raw.into_iter().filter(VersionInterval::is_valid).collect();
        valid.sort_by(|a, b| cmp_lower(&a.lower, &b.lower));
        let mut merged: Vec<VersionInterval> = Vec::with_capacity(valid.len());
        for iv in valid {
            if let Some(last) = merged.last_mut()
                && bounds_touch_or_overlap(&last.upper, &iv.lower)
            {
                if cmp_upper(&iv.upper, &last.upper) == Ordering::Greater {
                    last.upper = iv.upper;
                }
                continue;
            }
            merged.push(iv);
        }
        Self { intervals: merged }
    }

    pub fn intervals(&self) -> &[VersionInterval] {
        &self.intervals
    }

    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty()
    }

    pub fn is_any(&self) -> bool {
        self.intervals.len() == 1
            && self.intervals[0].lower == Bound::Unbounded
            && self.intervals[0].upper == Bound::Unbounded
    }

    pub fn contains(&self, raw: &str) -> bool {
        let v = Version::new(raw);
        self.intervals.iter().any(|iv| iv.contains(&v))
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut all = Vec::with_capacity(self.intervals.len() + other.intervals.len());
        all.extend(self.intervals.iter().cloned());
        all.extend(other.intervals.iter().cloned());
        Self::from_intervals(all)
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut out = Vec::new();
        for a in &self.intervals {
            for b in &other.intervals {
                let lower = max_lower(&a.lower, &b.lower);
                let upper = min_upper(&a.upper, &b.upper);
                let iv = VersionInterval { lower, upper };
                if iv.is_valid() {
                    out.push(iv);
                }
            }
        }
        Self::from_intervals(out)
    }

    pub fn complement(&self) -> Self {
        if self.intervals.is_empty() {
            return Self::any();
        }
        let mut out = Vec::new();
        let mut cursor = Bound::Unbounded;
        for iv in &self.intervals {
            let gap_upper = invert_lower_to_upper(&iv.lower);
            if let Some(upper) = gap_upper {
                let candidate = VersionInterval {
                    lower: cursor,
                    upper,
                };
                if candidate.is_valid() {
                    out.push(candidate);
                }
            }
            match invert_upper_to_lower(&iv.upper) {
                Some(next_lo) => cursor = next_lo,
                None => return Self::from_intervals(out),
            }
        }
        let tail = VersionInterval {
            lower: cursor,
            upper: Bound::Unbounded,
        };
        if tail.is_valid() {
            out.push(tail);
        }
        Self::from_intervals(out)
    }

    pub fn format_human(&self) -> String {
        if self.is_empty() {
            return "∅".to_owned();
        }
        if self.is_any() {
            return "*".to_owned();
        }
        self.intervals
            .iter()
            .map(|iv| match (&iv.lower, &iv.upper) {
                (Bound::Included(a), Bound::Included(b)) if a == b => format!("={}", a.0),
                (Bound::Included(a), Bound::Unbounded) => format!(">={}", a.0),
                (Bound::Excluded(a), Bound::Unbounded) => format!(">{}", a.0),
                (Bound::Unbounded, Bound::Included(b)) => format!("<={}", b.0),
                (Bound::Unbounded, Bound::Excluded(b)) => format!("<{}", b.0),
                (lo, hi) => {
                    let lch = if matches!(lo, Bound::Included(_)) {
                        '['
                    } else {
                        '('
                    };
                    let rch = if matches!(hi, Bound::Included(_)) {
                        ']'
                    } else {
                        ')'
                    };
                    let ls = bound_str(lo);
                    let hs = bound_str(hi);
                    format!("{lch}{ls}, {hs}{rch}")
                }
            })
            .collect::<Vec<_>>()
            .join(" 或 ")
    }

    /// 解析 Maven `VersionRange`（例如 `[1.20,1.20.2),[1.20.4]`、`[47.4.0,)`、`1.21.1`）。
    pub fn parse_maven(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed == "*" {
            return Some(Self::any());
        }
        if !trimmed.contains('[') && !trimmed.contains('(') {
            return Some(Self::from_intervals(vec![VersionInterval {
                lower: Bound::Included(Version::new(trimmed)),
                upper: Bound::Unbounded,
            }]));
        }

        let clauses = split_top_level_commas(trimmed)?;
        let mut out = Self::empty();
        for clause in clauses {
            let lo_incl = clause.starts_with('[');
            let lo_excl = clause.starts_with('(');
            let hi_incl = clause.ends_with(']');
            let hi_excl = clause.ends_with(')');
            if !(lo_incl || lo_excl) || !(hi_incl || hi_excl) || clause.len() < 2 {
                return None;
            }
            let inner = &clause[1..clause.len() - 1];
            let iv = if let Some((l_raw, r_raw)) = inner.split_once(',') {
                let l = l_raw.trim();
                let r = r_raw.trim();
                let lower = if l.is_empty() {
                    Bound::Unbounded
                } else if lo_incl {
                    Bound::Included(Version::new(l))
                } else {
                    Bound::Excluded(Version::new(l))
                };
                let upper = if r.is_empty() {
                    Bound::Unbounded
                } else if hi_incl {
                    Bound::Included(Version::new(r))
                } else {
                    Bound::Excluded(Version::new(r))
                };
                VersionInterval { lower, upper }
            } else {
                if !lo_incl || !hi_incl {
                    return None;
                }
                let v = Version::new(inner);
                if v.0.is_empty() {
                    return None;
                }
                VersionInterval {
                    lower: Bound::Included(v.clone()),
                    upper: Bound::Included(v),
                }
            };
            out = out.union(&Self::from_intervals(vec![iv]));
        }
        Some(out)
    }

    /// 解析 Fabric / Quilt Extended SemVer（支持 `||`、空格 AND、`^`、`~`、`1.20.x`、`>=`/`<=`/`>`/`<`/`=`）。
    pub fn parse_fabric(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        if matches!(trimmed, "*" | "x" | "X") {
            return Some(Self::any());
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
                let tok_set = parse_fabric_token(token)?;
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
            return Self::parse_fabric(s);
        }
        if let Some(arr) = val.as_array() {
            if arr.is_empty() {
                return None;
            }
            let mut out = Self::empty();
            let mut ok = false;
            for item in arr {
                if let Some(sub) = item.as_str().and_then(Self::parse_fabric) {
                    out = out.union(&sub);
                    ok = true;
                }
            }
            return ok.then_some(out);
        }
        None
    }
}

fn bound_str(b: &Bound) -> &str {
    match b {
        Bound::Unbounded => "",
        Bound::Included(v) | Bound::Excluded(v) => &v.0,
    }
}

fn cmp_lower(a: &Bound, b: &Bound) -> Ordering {
    match (a, b) {
        (Bound::Unbounded, Bound::Unbounded) => Ordering::Equal,
        (Bound::Unbounded, _) => Ordering::Less,
        (_, Bound::Unbounded) => Ordering::Greater,
        (Bound::Included(x), Bound::Included(y)) | (Bound::Excluded(x), Bound::Excluded(y)) => {
            compare_version(&x.0, &y.0)
        }
        (Bound::Included(x), Bound::Excluded(y)) => match compare_version(&x.0, &y.0) {
            Ordering::Equal => Ordering::Less,
            ord => ord,
        },
        (Bound::Excluded(x), Bound::Included(y)) => match compare_version(&x.0, &y.0) {
            Ordering::Equal => Ordering::Greater,
            ord => ord,
        },
    }
}

fn cmp_upper(a: &Bound, b: &Bound) -> Ordering {
    match (a, b) {
        (Bound::Unbounded, Bound::Unbounded) => Ordering::Equal,
        (Bound::Unbounded, _) => Ordering::Greater,
        (_, Bound::Unbounded) => Ordering::Less,
        (Bound::Included(x), Bound::Included(y)) | (Bound::Excluded(x), Bound::Excluded(y)) => {
            compare_version(&x.0, &y.0)
        }
        (Bound::Included(x), Bound::Excluded(y)) => match compare_version(&x.0, &y.0) {
            Ordering::Equal => Ordering::Greater,
            ord => ord,
        },
        (Bound::Excluded(x), Bound::Included(y)) => match compare_version(&x.0, &y.0) {
            Ordering::Equal => Ordering::Less,
            ord => ord,
        },
    }
}

fn bounds_touch_or_overlap(upper: &Bound, lower: &Bound) -> bool {
    match (upper, lower) {
        (Bound::Unbounded, _) | (_, Bound::Unbounded) => true,
        (Bound::Included(u), Bound::Included(l))
        | (Bound::Included(u), Bound::Excluded(l))
        | (Bound::Excluded(u), Bound::Included(l)) => compare_version(&u.0, &l.0) != Ordering::Less,
        (Bound::Excluded(u), Bound::Excluded(l)) => {
            compare_version(&u.0, &l.0) == Ordering::Greater
        }
    }
}

fn max_lower(a: &Bound, b: &Bound) -> Bound {
    if cmp_lower(a, b) == Ordering::Greater {
        a.clone()
    } else {
        b.clone()
    }
}

fn min_upper(a: &Bound, b: &Bound) -> Bound {
    if cmp_upper(a, b) == Ordering::Less {
        a.clone()
    } else {
        b.clone()
    }
}

fn invert_lower_to_upper(lo: &Bound) -> Option<Bound> {
    match lo {
        Bound::Unbounded => None,
        Bound::Included(v) => Some(Bound::Excluded(v.clone())),
        Bound::Excluded(v) => Some(Bound::Included(v.clone())),
    }
}

fn invert_upper_to_lower(hi: &Bound) -> Option<Bound> {
    match hi {
        Bound::Unbounded => None,
        Bound::Included(v) => Some(Bound::Excluded(v.clone())),
        Bound::Excluded(v) => Some(Bound::Included(v.clone())),
    }
}

fn split_top_level_commas(spec: &str) -> Option<Vec<&str>> {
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
    if depth != 0 {
        return None;
    }
    parts.push(spec[start..].trim());
    Some(parts)
}

fn parse_fabric_token(token: &str) -> Option<VersionSet> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if matches!(t, "*" | "x" | "X") {
        return Some(VersionSet::any());
    }
    if let Some(rest) = t.strip_prefix(">=") {
        return Some(VersionSet::from_intervals(vec![VersionInterval {
            lower: Bound::Included(Version::new(rest)),
            upper: Bound::Unbounded,
        }]));
    }
    if let Some(rest) = t.strip_prefix('>') {
        return Some(VersionSet::from_intervals(vec![VersionInterval {
            lower: Bound::Excluded(Version::new(rest)),
            upper: Bound::Unbounded,
        }]));
    }
    if let Some(rest) = t.strip_prefix("<=") {
        return Some(VersionSet::from_intervals(vec![VersionInterval {
            lower: Bound::Unbounded,
            upper: Bound::Included(Version::new(rest)),
        }]));
    }
    if let Some(rest) = t.strip_prefix('<') {
        return Some(VersionSet::from_intervals(vec![VersionInterval {
            lower: Bound::Unbounded,
            upper: Bound::Excluded(Version::new(rest)),
        }]));
    }
    if let Some(rest) = t.strip_prefix('=') {
        return Some(VersionSet::exact(rest));
    }
    if let Some(rest) = t.strip_prefix('^') {
        return parse_caret(rest);
    }
    if let Some(rest) = t.strip_prefix('~') {
        return parse_tilde(rest);
    }
    if t.contains(".x") || t.contains(".X") || t.ends_with(".*") {
        return parse_x_range(t);
    }
    Some(VersionSet::exact(t))
}

fn parse_numeric_prefix(raw: &str) -> Vec<u64> {
    raw.trim()
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

fn parse_caret(raw: &str) -> Option<VersionSet> {
    let nums = parse_numeric_prefix(raw);
    let major = *nums.first()?;
    let minor = nums.get(1).copied().unwrap_or(0);
    let patch = nums.get(2).copied().unwrap_or(0);
    let upper = if major > 0 {
        format!("{}.0.0", major + 1)
    } else if minor > 0 {
        format!("0.{}.0", minor + 1)
    } else {
        format!("0.0.{}", patch + 1)
    };
    Some(VersionSet::from_intervals(vec![VersionInterval {
        lower: Bound::Included(Version::new(raw)),
        upper: Bound::Excluded(Version::new(upper)),
    }]))
}

fn parse_tilde(raw: &str) -> Option<VersionSet> {
    let nums = parse_numeric_prefix(raw);
    let major = *nums.first()?;
    let upper = match nums.get(1).copied() {
        Some(minor) => format!("{major}.{}.0", minor + 1),
        None => format!("{}.0.0", major + 1),
    };
    Some(VersionSet::from_intervals(vec![VersionInterval {
        lower: Bound::Included(Version::new(raw)),
        upper: Bound::Excluded(Version::new(upper)),
    }]))
}

fn parse_x_range(raw: &str) -> Option<VersionSet> {
    let parts: Vec<&str> = raw.trim().split('.').collect();
    let mut lo_nums = Vec::new();
    for p in &parts {
        if matches!(*p, "x" | "X" | "*") {
            break;
        }
        lo_nums.push(p.parse::<u64>().ok()?);
    }
    if lo_nums.is_empty() {
        return Some(VersionSet::any());
    }
    let mut hi_nums = lo_nums.clone();
    if let Some(last) = hi_nums.last_mut() {
        *last += 1;
    }
    while lo_nums.len() < 3 {
        lo_nums.push(0);
    }
    while hi_nums.len() < 3 {
        hi_nums.push(0);
    }
    let lo = lo_nums
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let hi = hi_nums
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".");
    Some(VersionSet::from_intervals(vec![VersionInterval {
        lower: Bound::Included(Version::new(lo)),
        upper: Bound::Excluded(Version::new(hi)),
    }]))
}

#[cfg(test)]
#[path = "range_tests.rs"]
mod tests;
