//! Java 扫描、选择、自动下载（`runtime`）。
//!
//! 版本号读 Java 目录下的 `release` 文件（不用启动 Java，快）；
//! 32 / 64 位读 `java.exe` 的文件头判断（有的运行时 `release` 里没写架构）。

pub mod fallback_vendor;
pub mod prefs;
pub mod runtime;

pub use prefs::{JavaEntry, JavaOverview, JavaPrefs, JavaPrefsStore, overview};
pub use runtime::{JavaContext, JavaError, JavaLocator, JavaRequest, find_or_install};

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha1::{Digest, Sha1};

/// Java 可执行文件的真实 CPU 架构（独立于宿主启动器编译目标架构，例如 Apple Silicon 上的 Rosetta x64 Java）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JavaArch {
    X64,
    Arm64,
    X86,
    #[default]
    Unknown,
}

impl JavaArch {
    pub const fn is_64bit(self) -> bool {
        !matches!(self, JavaArch::X86)
    }

    /// 映射到 Mojang `rules[].os.arch` 字段的规范名称。
    pub fn as_mojang_arch(self) -> &'static str {
        match self {
            JavaArch::X64 => "x86_64",
            JavaArch::Arm64 => "arm64",
            JavaArch::X86 => "x86",
            JavaArch::Unknown => match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86" => "x86",
                _ => "x86_64",
            },
        }
    }
}

/// 这个 Java 是从哪来的（决定界面上能不能删、能不能移除）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JavaOrigin {
    /// 启动器自己下载的（在游戏目录的 `.mcl-java` 里，可以删，需要时会再下）
    Downloaded,
    /// 用户在设置里手动添加的
    Manual,
    /// 官方启动器自带的
    Official,
    /// 电脑上装的（JAVA_HOME、PATH、Program Files、注册表）
    System,
}

impl JavaOrigin {
    /// 日志、命令行里显示的名字
    pub fn label(self) -> &'static str {
        match self {
            JavaOrigin::Downloaded => "启动器下载",
            JavaOrigin::Manual => "手动添加",
            JavaOrigin::Official => "官方启动器",
            JavaOrigin::System => "电脑上装的",
        }
    }
}

/// 一个找到的 Java。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct JavaInstall {
    /// Java 主目录（里面有 `bin/`）
    pub home: PathBuf,
    /// 启动游戏用的程序（Windows 上是 `java.exe`，配合「不弹控制台窗口」标志使用，才能读到日志）
    pub executable: PathBuf,
    /// 完整版本号，例如 `21.0.7`、`1.8.0_381`
    pub version: String,
    /// 主版本号，例如 21、8
    pub major: u32,
    pub is_64bit: bool,
    /// Java 真实指令集架构（通过可执行文件头探测或 `release` / 运行时属性回退确定）
    pub arch: JavaArch,
    /// 从哪来的
    pub origin: JavaOrigin,
    /// 谁做的（`release` 文件里的 `IMPLEMENTOR`，例如 Microsoft、Eclipse Adoptium）
    pub vendor: Option<String>,
}

impl JavaInstall {
    /// 界面用的 ID（由主目录算出来，同一个目录每次都一样）
    pub fn id(&self) -> String {
        java_id(&self.home)
    }

    /// 判断当前 Java 是否受 CVE-2026-114938（Java4Shell）影响。
    pub fn java4shell_vulnerable(&self) -> bool {
        is_java4shell_vulnerable(self.major, &self.version, self.arch)
    }
}

/// 解析版本字符串前导点分数字段（忽略 `+build`、`-ea`、`_xxx` 等后缀；缺段补 0）。
fn parse_numeric_tuple(version: &str) -> (u32, u32, u32, u32) {
    let core = version
        .split(['+', '-', '_'])
        .next()
        .unwrap_or(version)
        .trim();
    let mut parts = core.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// 判断某个 Java 运行时是否受 CVE-2026-114938（Java4Shell，OpenJDK 17+ x86-64 AVX-512 Base64 越界写）影响。
pub fn is_java4shell_vulnerable(major: u32, version: &str, arch: JavaArch) -> bool {
    if major < 17 {
        return false;
    }
    let is_x64 =
        arch == JavaArch::X64 || (arch == JavaArch::Unknown && cfg!(target_arch = "x86_64"));
    if !is_x64 {
        return false;
    }
    let (_, minor, sec, patch) = parse_numeric_tuple(version);
    match major {
        17 => (minor, sec, patch) < (0, 21, 1),
        21 => (minor, sec, patch) < (0, 13, 1),
        25 => (minor, sec, patch) < (0, 5, 1),
        18..=20 | 22..=24 | 26 => true,
        _ => false,
    }
}

/// 比较目录用的写法：小写、统一成反斜杠、去掉末尾的斜杠
pub(crate) fn home_key(home: &Path) -> String {
    home.to_string_lossy()
        .to_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_owned()
}

/// Java 的 ID：主目录的 SHA-1 前 12 位（界面只认 ID，不碰路径）
pub fn java_id(home: &Path) -> String {
    let digest = Sha1::digest(home_key(home).as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// 扫描这台电脑上的 Java。`downloaded` 是启动器自己下载的目录，`manual` 是用户手动添加的。
pub fn scan(downloaded: &[PathBuf], manual: &[PathBuf]) -> Vec<JavaInstall> {
    let mut candidates: Vec<(PathBuf, JavaOrigin)> = Vec::new();
    for home in downloaded {
        candidates.push((home.clone(), JavaOrigin::Downloaded));
    }
    for home in manual {
        candidates.push((home.clone(), JavaOrigin::Manual));
    }
    collect_official_runtimes(&mut candidates);
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        candidates.push((PathBuf::from(home), JavaOrigin::System));
    }
    collect_path_entries(&mut candidates);
    collect_program_files(&mut candidates);
    collect_registry(&mut candidates);
    collect_unix_system_javas(&mut candidates);

    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (home, origin) in candidates {
        if !seen.insert(home_key(&home)) {
            continue;
        }
        if let Some(install) = inspect(&home, origin) {
            found.push(install);
        }
    }
    found.sort_by(|a, b| {
        b.major
            .cmp(&a.major)
            .then_with(|| lumi_meta::maven::compare_version(&b.version, &a.version))
    });
    found
}

/// 在给定目录结构中解析真实 `JAVA_HOME`（含 `bin/` 与 `release`）和 `java` 可执行路径：
/// 兼容普通 `<home>/bin/java`、macOS `<dir>/jre.bundle/Contents/Home/bin/java` 与 `<dir>/Contents/Home/bin/java`。
fn resolve_java_home_and_bin(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let bin_name = if cfg!(windows) { "java.exe" } else { "java" };
    let candidates = [
        dir.to_path_buf(),
        dir.join("jre.bundle").join("Contents").join("Home"),
        dir.join("Contents").join("Home"),
    ];
    for candidate_home in candidates {
        let exe = candidate_home.join("bin").join(bin_name);
        if exe.is_file() {
            return Some((candidate_home, exe));
        }
    }
    None
}

/// 检查一个目录是不是可用的 Java。
pub fn inspect(home: &Path, origin: JavaOrigin) -> Option<JavaInstall> {
    let (resolved_home, executable) = resolve_java_home_and_bin(home)?;
    let release = std::fs::read_to_string(resolved_home.join("release")).ok();

    let (version, mut vendor, release_arch) = if let Some(ref rel) = release {
        let ver = release_value(rel, "JAVA_VERSION");
        let imp = release_value(rel, "IMPLEMENTOR").filter(|v| !v.is_empty());
        let arch = release_value(rel, "OS_ARCH").map(|s| arch_from_os_arch(&s));
        (ver, imp, arch)
    } else {
        (None, None, None)
    };

    let (version, probed_arch) = match version {
        Some(v) => (v, None),
        None => {
            let probe = probe_java_properties(&executable)?;
            if vendor.is_none() {
                vendor = probe.vendor;
            }
            (probe.version, probe.arch)
        }
    };

    let major = major_version(&version)?;
    let mut arch = detect_binary_arch(&executable);
    if arch == JavaArch::Unknown {
        arch = probed_arch.or(release_arch).unwrap_or(JavaArch::Unknown);
    }
    let is_64bit = if arch != JavaArch::Unknown {
        arch.is_64bit()
    } else {
        executable_is_64bit(&executable).unwrap_or(true)
    };

    Some(JavaInstall {
        home: home.to_path_buf(),
        executable,
        version,
        major,
        is_64bit,
        arch,
        origin,
        vendor,
    })
}

/// 当旧版 JRE 缺失 `release` 文件时，以 3 秒超时运行 `java -XshowSettings:properties -version` 探测版本与架构。
struct JavaProbeInfo {
    version: String,
    vendor: Option<String>,
    arch: Option<JavaArch>,
}

fn probe_java_properties(executable: &Path) -> Option<JavaProbeInfo> {
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.args(["-XshowSettings:properties", "-version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    let output = child.wait_with_output().ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut version = None;
    let mut vendor = None;
    let mut arch = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("java.version =") {
            let v = val.trim();
            if !v.is_empty() {
                version = Some(v.to_owned());
            }
        } else if let Some(val) = trimmed.strip_prefix("java.vendor =") {
            let v = val.trim();
            if !v.is_empty() {
                vendor = Some(v.to_owned());
            }
        } else if let Some(val) = trimmed.strip_prefix("os.arch =") {
            arch = Some(arch_from_os_arch(val.trim()));
        }
    }
    Some(JavaProbeInfo {
        version: version?,
        vendor,
        arch,
    })
}

fn arch_from_os_arch(raw: &str) -> JavaArch {
    match raw.trim().to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" | "x64" => JavaArch::X64,
        "aarch64" | "arm64" => JavaArch::Arm64,
        "x86" | "i386" | "i486" | "i586" | "i686" => JavaArch::X86,
        _ => JavaArch::Unknown,
    }
}

/// 用户选了一个 java.exe（或者 Java 的目录）：找到它的主目录。
/// `…/bin/java.exe`、`…/bin/javaw.exe`、`…/bin`、主目录本身都认。
pub fn home_of(picked: &Path) -> PathBuf {
    let is_exe = picked
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            let n = n.to_ascii_lowercase();
            n == "java.exe" || n == "javaw.exe" || n == "java"
        });
    let dir = if is_exe {
        picked.parent().unwrap_or(picked)
    } else {
        picked
    };
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
    {
        dir.parent().unwrap_or(dir).to_path_buf()
    } else {
        dir.to_path_buf()
    }
}

/// 按版本要求挑一个 Java：
/// 1. 主版本号一致的优先（64 位优先、小版本新的优先）
/// 2. Mojang 官方直接提供运行时的标准 LTS 主版本（8、16、17、21、25）以及 16 及以下老版本严格匹配一致主版本，
///    本机缺少时返回 `None` 交由启动器自动下载对应官方运行时，避免把 Java 25 喂给 MC 1.20.1 等旧版加载器触发 ASM 字节码不兼容
/// 3. 仅当要求的是非标准中间大版本（如 18–20、22–24、26+）时，回退选用本机不低于要求的最接近版本
pub fn select(installs: &[JavaInstall], required: u32) -> Option<&JavaInstall> {
    let better = |a: &&JavaInstall, b: &&JavaInstall| {
        a.is_64bit
            .cmp(&b.is_64bit)
            .then_with(|| lumi_meta::maven::compare_version(&a.version, &b.version))
    };
    if let Some(exact) = installs
        .iter()
        .filter(|j| j.major == required)
        .max_by(better)
    {
        return Some(exact);
    }
    if required > 17 && !lumi_meta::range::is_java_lts(required) {
        let lowest_newer = installs
            .iter()
            .filter(|j| j.major > required)
            .map(|j| j.major)
            .min()?;
        return installs
            .iter()
            .filter(|j| j.major == lowest_newer)
            .max_by(better);
    }
    None
}

fn release_value(release: &str, key: &str) -> Option<String> {
    release.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix('=')?;
        Some(value.trim().trim_matches('"').to_owned())
    })
}

/// `1.8.0_381` → 8；`21.0.7` → 21；`17` → 17
fn major_version(version: &str) -> Option<u32> {
    lumi_meta::range::parse_java_major(version)
}

/// 按兼容主版本列表（如版本补丁声明的 `compatibleJavaMajors`）优先从已装 Java 中挑选。
pub fn select_compatible<'a>(
    installs: &'a [JavaInstall],
    required: u32,
    compatible_majors: &[u32],
) -> Option<&'a JavaInstall> {
    if !compatible_majors.is_empty() {
        let mut sorted = compatible_majors.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.contains(&required)
            && let Some(exact) = select(installs, required)
        {
            return Some(exact);
        }
        for major in sorted.into_iter().rev() {
            if let Some(found) = select(installs, major) {
                return Some(found);
            }
        }
    }
    select(installs, required)
}

// 跳过手写版本比较，已统一委托 `lumi_meta::maven::compare_version`

/// 纯 Rust 零进程二进制头架构嗅探：同时识别 Windows PE、Linux ELF 与 macOS Mach-O（含 Fat Binary）。
pub fn detect_binary_arch(path: &Path) -> JavaArch {
    let Ok(mut file) = std::fs::File::open(path) else {
        return JavaArch::Unknown;
    };
    let mut header = [0u8; 4096];
    let Ok(n) = file.read(&mut header) else {
        return JavaArch::Unknown;
    };
    if n < 4 {
        return JavaArch::Unknown;
    }
    let slice = &header[..n];

    // 1. Windows PE (MZ)
    if slice.starts_with(b"MZ") && n >= 0x40 {
        let pe_offset = u32::from_le_bytes([slice[0x3C], slice[0x3D], slice[0x3E], slice[0x3F]]);
        let pos = pe_offset as usize;
        let machine = if pos + 6 <= n && &slice[pos..pos + 4] == b"PE\0\0" {
            Some(u16::from_le_bytes([slice[pos + 4], slice[pos + 5]]))
        } else if file.seek(SeekFrom::Start(u64::from(pe_offset))).is_ok() {
            let mut buf = [0u8; 6];
            if file.read_exact(&mut buf).is_ok() && &buf[0..4] == b"PE\0\0" {
                Some(u16::from_le_bytes([buf[4], buf[5]]))
            } else {
                None
            }
        } else {
            None
        };
        if let Some(m) = machine {
            return match m {
                0x8664 => JavaArch::X64,
                0xAA64 => JavaArch::Arm64,
                0x014C => JavaArch::X86,
                _ => JavaArch::Unknown,
            };
        }
    }

    // 2. Linux ELF (\x7FELF)
    if slice.starts_with(b"\x7FELF") && n >= 20 {
        let is_be = slice[5] == 2;
        let e_machine = if is_be {
            u16::from_be_bytes([slice[18], slice[19]])
        } else {
            u16::from_le_bytes([slice[18], slice[19]])
        };
        return match e_machine {
            62 => JavaArch::X64,
            183 => JavaArch::Arm64,
            3 => JavaArch::X86,
            _ => JavaArch::Unknown,
        };
    }

    // 3. macOS Mach-O / Universal Fat Binary
    if n >= 8 {
        let magic_be = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]);
        let magic_le = u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
        match (magic_be, magic_le) {
            // Mach-O LE 64 / 32
            (_, 0xFEED_FACF) | (_, 0xFEED_FACE) => {
                let cputype = u32::from_le_bytes([slice[4], slice[5], slice[6], slice[7]]);
                return macho_cpu_to_arch(cputype);
            }
            // Mach-O BE 64 / 32
            (0xFEED_FACF, _) | (0xFEED_FACE, _) => {
                return macho_cpu_to_arch(u32::from_be_bytes([
                    slice[4], slice[5], slice[6], slice[7],
                ]));
            }
            // Universal Fat Binary (0xCAFEBABE, distinguish from Java class file via nfat_arch <= 32)
            (0xCAFE_BABE, _) => {
                let nfat = u32::from_be_bytes([slice[4], slice[5], slice[6], slice[7]]);
                if (1..=32).contains(&nfat) {
                    let mut has_arm64 = false;
                    let mut has_x64 = false;
                    let mut has_x86 = false;
                    for i in 0..(nfat as usize) {
                        let off = 8 + i * 20;
                        if off + 4 > n {
                            break;
                        }
                        let cpu = u32::from_be_bytes([
                            slice[off],
                            slice[off + 1],
                            slice[off + 2],
                            slice[off + 3],
                        ]);
                        match macho_cpu_to_arch(cpu) {
                            JavaArch::Arm64 => has_arm64 = true,
                            JavaArch::X64 => has_x64 = true,
                            JavaArch::X86 => has_x86 = true,
                            JavaArch::Unknown => {}
                        }
                    }
                    if std::env::consts::ARCH == "aarch64" && has_arm64 {
                        return JavaArch::Arm64;
                    }
                    if has_x64 {
                        return JavaArch::X64;
                    }
                    if has_arm64 {
                        return JavaArch::Arm64;
                    }
                    if has_x86 {
                        return JavaArch::X86;
                    }
                }
            }
            _ => {}
        }
    }

    JavaArch::Unknown
}

fn macho_cpu_to_arch(cputype: u32) -> JavaArch {
    match cputype {
        0x0100_0007 => JavaArch::X64,
        0x0100_000C => JavaArch::Arm64,
        7 => JavaArch::X86,
        _ => JavaArch::Unknown,
    }
}

/// 读可执行文件头判断是否 64 位。
fn executable_is_64bit(path: &Path) -> Option<bool> {
    match detect_binary_arch(path) {
        JavaArch::Unknown => None,
        arch => Some(arch.is_64bit()),
    }
}

/// 官方启动器（含微软商店版与 macOS / Linux 官方版）自带的运行时。
fn collect_official_runtimes(out: &mut Vec<(PathBuf, JavaOrigin)>) {
    let mut roots = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(appdata).join(".minecraft").join("runtime"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(
            PathBuf::from(local)
                .join("Packages")
                .join("Microsoft.4297127D64EC6_8wekyb3d8bbwe")
                .join("LocalCache")
                .join("Local")
                .join("runtime"),
        );
    }
    if let Some(home) = std::env::var_os("HOME") {
        #[cfg(target_os = "macos")]
        {
            roots.push(
                PathBuf::from(&home)
                    .join("Library")
                    .join("Application Support")
                    .join("minecraft")
                    .join("runtime"),
            );
        }
        #[cfg(target_os = "linux")]
        {
            roots.push(PathBuf::from(&home).join(".minecraft").join("runtime"));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = home;
        }
    }
    for root in roots {
        for component in subdirs(&root) {
            out.push((component.clone(), JavaOrigin::Official));
            let name = component
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            for platform in subdirs(&component) {
                out.push((platform.join(&name), JavaOrigin::Official));
            }
        }
    }
}

fn collect_path_entries(out: &mut Vec<(PathBuf, JavaOrigin)>) {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    for dir in std::env::split_paths(&path) {
        if dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(home) = dir.parent()
        {
            out.push((home.to_path_buf(), JavaOrigin::System));
        }
    }
}

fn collect_program_files(out: &mut Vec<(PathBuf, JavaOrigin)>) {
    const VENDORS: &[&str] = &[
        "Java",
        "Eclipse Adoptium",
        "Eclipse Foundation",
        "Zulu",
        "Microsoft",
        "BellSoft",
        "Amazon Corretto",
        "Semeru",
        "Semeru Runtimes",
        "Liberica",
    ];
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        let Some(base) = std::env::var_os(var) else {
            continue;
        };
        for vendor in VENDORS {
            for home in subdirs(&PathBuf::from(&base).join(vendor)) {
                out.push((home, JavaOrigin::System));
            }
        }
    }
}

#[cfg(windows)]
fn collect_registry(out: &mut Vec<(PathBuf, JavaOrigin)>) {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for root in ["SOFTWARE", "SOFTWARE\\WOW6432Node"] {
        for kind in [
            "JDK",
            "JRE",
            "Java Development Kit",
            "Java Runtime Environment",
        ] {
            let Ok(key) = hklm.open_subkey(format!("{root}\\JavaSoft\\{kind}")) else {
                continue;
            };
            for version in key.enum_keys().flatten() {
                if let Ok(sub) = key.open_subkey(&version)
                    && let Ok(home) = sub.get_value::<String, _>("JavaHome")
                {
                    out.push((PathBuf::from(home), JavaOrigin::System));
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn collect_registry(_out: &mut Vec<(PathBuf, JavaOrigin)>) {}

/// 补齐 macOS 与 Linux 系统标准目录、SDKMAN 及 Flatpak 沙盒内的 Java 发现。
fn collect_unix_system_javas(out: &mut Vec<(PathBuf, JavaOrigin)>) {
    #[cfg(target_os = "macos")]
    {
        for dir in subdirs(Path::new("/Library/Java/JavaVirtualMachines")) {
            out.push((dir, JavaOrigin::System));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let user_jvm = PathBuf::from(&home)
                .join("Library")
                .join("Java")
                .join("JavaVirtualMachines");
            for dir in subdirs(&user_jvm) {
                out.push((dir, JavaOrigin::System));
            }
            for dir in subdirs(
                &PathBuf::from(&home)
                    .join(".sdkman")
                    .join("candidates")
                    .join("java"),
            ) {
                out.push((dir, JavaOrigin::System));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for root in ["/usr/lib/jvm", "/usr/java", "/app/jdk"] {
            for dir in subdirs(Path::new(root)) {
                out.push((dir, JavaOrigin::System));
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let sdkman = PathBuf::from(home)
                .join(".sdkman")
                .join("candidates")
                .join("java");
            for dir in subdirs(&sdkman) {
                out.push((dir, JavaOrigin::System));
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = out;
    }
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn java(version: &str, is_64bit: bool) -> JavaInstall {
        JavaInstall {
            home: PathBuf::from(format!("C:/java/{version}")),
            executable: PathBuf::from("java.exe"),
            version: version.to_owned(),
            major: major_version(version).unwrap(),
            is_64bit,
            arch: if is_64bit {
                JavaArch::X64
            } else {
                JavaArch::X86
            },
            origin: JavaOrigin::System,
            vendor: None,
        }
    }

    #[test]
    fn parses_major_versions() {
        assert_eq!(major_version("1.8.0_381"), Some(8));
        assert_eq!(major_version("21.0.7"), Some(21));
        assert_eq!(major_version("17"), Some(17));
        assert_eq!(major_version("25-ea"), Some(25));
        assert_eq!(major_version("garbage"), None);
    }

    #[test]
    fn reads_release_file_values() {
        let release = "JAVA_VERSION=\"21.0.7\"\nMODULES=\"java.base\"\nOS_ARCH=\"amd64\"";
        assert_eq!(
            release_value(release, "JAVA_VERSION").as_deref(),
            Some("21.0.7")
        );
        assert_eq!(release_value(release, "OS_ARCH").as_deref(), Some("amd64"));
        assert_eq!(release_value(release, "MISSING"), None);
    }

    #[test]
    fn prefers_exact_major_then_64bit_then_newest_patch() {
        let installs = [
            java("21.0.3", true),
            java("21.0.7", true),
            java("21.0.9", false),
            java("17.0.12", true),
        ];
        assert_eq!(select(&installs, 21).unwrap().version, "21.0.7");
        assert_eq!(select(&installs, 17).unwrap().version, "17.0.12");
    }

    #[test]
    fn lts_versions_require_exact_major_and_non_lts_fall_back_to_closest_newer() {
        let only_25 = [java("25.0.5.1", true)];
        assert!(
            select(&only_25, 17).is_none(),
            "MC 1.20.1 要求 Java 17 时绝不能自动塞入 Java 25"
        );
        assert!(
            select(&only_25, 21).is_none(),
            "MC 1.21.x 要求 Java 21 时绝不能自动塞入 Java 25"
        );
        assert_eq!(select(&only_25, 25).unwrap().major, 25);

        let installs = [java("25.0.1", true), java("23.0.2", true)];
        assert_eq!(select(&installs, 22).unwrap().major, 23);
    }

    #[test]
    fn old_versions_never_get_a_newer_java() {
        let installs = [java("21.0.7", true), java("17.0.12", true)];
        assert!(select(&installs, 8).is_none(), "老版本只能用 Java 8");
    }

    #[test]
    fn finds_the_home_of_a_picked_file() {
        let home = PathBuf::from(r"C:\Java\jdk-21");
        assert_eq!(home_of(Path::new(r"C:\Java\jdk-21\bin\java.exe")), home);
        assert_eq!(home_of(Path::new(r"C:\Java\jdk-21\bin\javaw.exe")), home);
        assert_eq!(home_of(Path::new(r"C:\Java\jdk-21\bin")), home);
        assert_eq!(home_of(Path::new(r"C:\Java\jdk-21")), home);
    }

    #[test]
    fn ids_ignore_case_and_slashes() {
        let id = java_id(Path::new(r"C:\Java\JDK-21\"));
        assert_eq!(id.len(), 12);
        assert_eq!(id, java_id(Path::new("c:/java/jdk-21")));
        assert_ne!(id, java_id(Path::new(r"C:\Java\jdk-17")));
    }

    #[test]
    fn reads_the_vendor_from_the_release_file() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = if cfg!(windows) { "java.exe" } else { "java" };
        std::fs::write(bin.join(exe), b"").unwrap();
        std::fs::write(
            dir.path().join("release"),
            "IMPLEMENTOR=\"Microsoft\"\nJAVA_VERSION=\"21.0.7\"\n",
        )
        .unwrap();
        let found = inspect(dir.path(), JavaOrigin::Manual).unwrap();
        assert_eq!(found.major, 21);
        assert_eq!(found.vendor.as_deref(), Some("Microsoft"));
        assert_eq!(found.origin, JavaOrigin::Manual);
    }

    #[test]
    fn compares_versions_numerically() {
        use std::cmp::Ordering;
        assert_eq!(
            lumi_meta::maven::compare_version("21.0.10", "21.0.9"),
            Ordering::Greater
        );
        assert_eq!(
            lumi_meta::maven::compare_version("1.8.0_381", "1.8.0_45"),
            Ordering::Greater
        );
    }

    #[test]
    fn detects_pe_elf_and_macho_binary_architectures() {
        let dir = tempfile::tempdir().unwrap();

        // PE x64 (0x8664)
        let pe_x64 = dir.path().join("pe_x64.exe");
        let mut buf = vec![0u8; 128];
        buf[0] = b'M';
        buf[1] = b'Z';
        buf[0x3C] = 0x40;
        buf[0x40..0x44].copy_from_slice(b"PE\0\0");
        buf[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        std::fs::write(&pe_x64, &buf).unwrap();
        assert_eq!(detect_binary_arch(&pe_x64), JavaArch::X64);

        // ELF ARM64 (e_machine = 183)
        let elf_arm = dir.path().join("elf_arm");
        let mut elf = vec![0u8; 64];
        elf[0..4].copy_from_slice(b"\x7FELF");
        elf[5] = 1; // LE
        elf[18..20].copy_from_slice(&183u16.to_le_bytes());
        std::fs::write(&elf_arm, &elf).unwrap();
        assert_eq!(detect_binary_arch(&elf_arm), JavaArch::Arm64);

        // Mach-O LE 64 x86_64
        let macho = dir.path().join("macho_x64");
        let mut mo = vec![0u8; 32];
        mo[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
        mo[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        std::fs::write(&macho, &mo).unwrap();
        assert_eq!(detect_binary_arch(&macho), JavaArch::X64);
    }

    #[test]
    fn inspects_macos_jre_bundle_layout() {
        let dir = tempfile::tempdir().unwrap();
        let bundle_home = dir.path().join("jre.bundle/Contents/Home");
        std::fs::create_dir_all(bundle_home.join("bin")).unwrap();
        let exe = if cfg!(windows) { "java.exe" } else { "java" };
        std::fs::write(bundle_home.join("bin").join(exe), b"").unwrap();
        std::fs::write(
            bundle_home.join("release"),
            "JAVA_VERSION=\"1.8.0_442\"\nOS_ARCH=\"aarch64\"\n",
        )
        .unwrap();

        let found = inspect(dir.path(), JavaOrigin::Downloaded).unwrap();
        assert_eq!(found.home, dir.path());
        assert_eq!(found.major, 8);
        assert_eq!(found.arch, JavaArch::Arm64);
    }

    #[test]
    fn respects_future_java_lts_cadence_and_non_lts_fallback() {
        let only_29 = [java("29.0.1", true)];
        assert!(
            select(&only_29, 25).is_none(),
            "Java 25 为 LTS，不应自动越级选到 Java 29"
        );
        assert_eq!(select(&only_29, 29).unwrap().major, 29);

        let newer_non_lts = [java("30.0.1", true), java("28.0.1", true)];
        assert_eq!(select(&newer_non_lts, 27).unwrap().major, 28);
    }

    #[test]
    fn detects_java4shell_affected_versions_and_architectures() {
        assert!(!is_java4shell_vulnerable(8, "1.8.0_451", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(11, "11.0.25", JavaArch::X64));
        assert!(is_java4shell_vulnerable(17, "17.0.20", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(17, "17.0.21.1", JavaArch::X64));
        assert!(is_java4shell_vulnerable(21, "21.0.12", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(21, "21.0.13.1+1", JavaArch::X64));
        assert!(is_java4shell_vulnerable(25, "25.0.4", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(25, "25.0.5.1", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(21, "21.0.7", JavaArch::Arm64));
        assert!(!is_java4shell_vulnerable(21, "21.0.7", JavaArch::X86));
        assert!(is_java4shell_vulnerable(22, "22.0.2", JavaArch::X64));
        assert!(!is_java4shell_vulnerable(27, "27.0.0", JavaArch::X64));
    }
}
