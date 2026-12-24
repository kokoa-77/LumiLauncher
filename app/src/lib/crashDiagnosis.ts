import type { TFunction } from "i18next";
import { getBackendErrorMessage } from "./backendErrors";
import type { CrashDiagnosis, LaunchRecord } from "./bindings";
import { memoryText } from "./records";

const CJK_CHAR_RE = /[\u4e00-\u9fff]/;
const MAX_SUMMARY_EVIDENCE_CHARS = 360;

/** 文件名末尾常见扩展名：防止无引号路径里的目录段跨空格吞掉后续正文与 Java 类路径 */
const FILE_EXT_GUARD = "(?<!\\.(?:jar|zip|json|txt|log|class|exe|dll|so|dylib|cfg|toml|nbt|dat))";
const PROSE_STOP_WORDS =
  "(?!at |in |from |with |and |or |failed\\b|error\\b|caused\\b|not |is |was |for |to |by )";
/** 正斜杠目录段（允许像 `Application Support` 这样带空格的目录名，但不跨越文件扩展名或英文介词） */
const FWD_PATH_SEG = `(?:[^\\s\\\\/:*?"<>|!,;()\\r\\n]+${FILE_EXT_GUARD}(?: ${PROSE_STOP_WORDS}[^\\s\\\\/:*?"<>|!,;()\\r\\n]+){0,2}\\/)`;
const FWD_PATH_LEAF = `[^\\s\\\\/:*?"<>|!;\\)\\]\\r\\n]+`;
const WIN_SEG_BODY = `(?:[^\\\\/:*?"<>|!,;()\\r\\n]|\\([^\\\\/:*?"<>|!,;()\\r\\n]{1,12}\\))+`;
const WIN_ESC_PATH_SEG = `(?:${WIN_SEG_BODY}${FILE_EXT_GUARD}\\\\\\\\)`;
const WIN_PATH_SEG = `(?:${WIN_SEG_BODY}${FILE_EXT_GUARD}\\\\)`;
const WIN_PATH_LEAF = `[^\\s\\\\/:*?"<>|!;\\)\\]\\r\\n]+`;

const FILE_URI_RE = new RegExp(
  `file:\\/+(?:localhost\\/)?(?:[A-Za-z]:[\\\\/])?${FWD_PATH_SEG}*${FWD_PATH_LEAF}`,
  "gi",
);
const WIN_ESCAPED_PATH_RE = new RegExp(
  `(?<![A-Za-z0-9_:/\\\\])[A-Za-z]:\\\\\\\\${WIN_ESC_PATH_SEG}*${WIN_PATH_LEAF}`,
  "g",
);
const WIN_BACKSLASH_PATH_RE = new RegExp(
  `(?<![A-Za-z0-9_:/\\\\])[A-Za-z]:\\\\${WIN_PATH_SEG}*${WIN_PATH_LEAF}`,
  "g",
);
const WIN_SLASH_PATH_RE = new RegExp(
  `(?<![A-Za-z0-9_:/\\\\])[A-Za-z]:\\/${FWD_PATH_SEG}*${FWD_PATH_LEAF}`,
  "g",
);
const POSIX_HOME_OR_SYS_PATH_RE = new RegExp(
  `(?<![A-Za-z0-9_.:/-])\\/(?:Users|home|root|Volumes|mnt|media|private|var|tmp|opt|Library|Applications)\\/${FWD_PATH_SEG}*${FWD_PATH_LEAF}`,
  "g",
);

export interface CrashSummaryContext {
  gameVersion: string;
  loader: string | null;
  auxiliaryLoaders?: string[];
  javaVersion?: string | null;
  memoryMb?: number | null;
  exitCode?: number | null;
  mods?: ReadonlyArray<{ enabled: boolean }>;
}

function inferGpuVendor(driverName: string): string {
  const lower = driverName.toLowerCase();
  if (lower.startsWith("ig")) return "Intel";
  if (lower.startsWith("atio") || lower.startsWith("amd")) return "AMD";
  if (lower.startsWith("nv")) return "NVIDIA";
  return "GPU";
}

/**
 * 按当前界面语言解析崩溃诊断主标题：
 * - 中文保留后端带有具体版本号与上下文的动态 `summary`；
 * - 英文及其他非中文语言一律按稳定 `rule` 查前端本地化词条，避免后端中文泄露。
 */
export function resolveCrashDiagnosisHeadline(
  diagnosis: Pick<CrashDiagnosis, "kind" | "rule" | "summary" | "evidence" | "suspects">,
  language: string,
  t: TFunction,
): string {
  if (language === "zh-CN") {
    return diagnosis.summary ?? t(`diagnostics.${diagnosis.kind}.title`);
  }

  const suspects = diagnosis.suspects.filter((s) => s.trim().length > 0);
  switch (diagnosis.rule) {
    case "gpu_driver_crash": {
      const driver = suspects[0];
      if (driver) {
        return t("diagnostics.rules.gpu_driver_crash", {
          vendor: inferGpuVendor(driver),
          driver,
        });
      }
      return t("diagnostics.rules.gpu_driver_crash_generic");
    }
    case "jvm_native_crash":
      return t("diagnostics.rules.jvm_native_crash");
    case "asm_class_version":
      return suspects.length > 0
        ? t("diagnostics.rules.asm_class_version_suspects", {
            suspects: suspects.join(" / "),
          })
        : t("diagnostics.rules.asm_class_version");
    case "mixin_version_conflict":
      return suspects.some((s) => s.toLowerCase() === "liteloader")
        ? t("diagnostics.rules.mixin_version_conflict_liteloader")
        : t("diagnostics.rules.mixin_version_conflict");
    case "java_runtime_incompatible":
      return diagnosis.evidence?.toLowerCase().includes("urlclassloader")
        ? t("diagnostics.rules.java_urlclassloader_incompatible")
        : t("diagnostics.rules.java_runtime_incompatible");
    case "out_of_memory":
      return t("diagnostics.rules.out_of_memory");
    case "javaagent_missing":
      return t("diagnostics.rules.javaagent_missing");
    case "missing_dependency":
      return t("diagnostics.rules.missing_dependency");
    case "mixin_apply_failed":
      return suspects.length > 0
        ? t("diagnostics.rules.mixin_apply_failed_suspects", {
            suspects: suspects.join(" / "),
          })
        : t("diagnostics.rules.mixin_apply_failed");
    case "mod_conflict":
      return t("diagnostics.rules.mod_conflict");
    case "malformed_json":
      return t("diagnostics.rules.malformed_json");
    case "zero_mods_discovered":
      return t("diagnostics.rules.zero_mods_discovered");
    case "corrupt_files":
      return t("diagnostics.rules.corrupt_files");
    case "quick_play_crash":
      return t("diagnostics.rules.quick_play_crash");
    case "network_timeout":
      return t("diagnostics.rules.network_timeout");
    default:
      return t(`diagnostics.${diagnosis.kind}.title`);
  }
}

/**
 * 解析失败启动记录的列表/页眉摘要，确保英文界面不会直接露出历史中文 `record.error`。
 */
export function resolveFailedRecordDetail(
  record: Pick<LaunchRecord, "error" | "errorCode">,
  language: string,
  t: TFunction,
): string {
  if (record.errorCode) {
    return getBackendErrorMessage(
      { code: record.errorCode, message: record.error ?? "" },
      language,
    );
  }
  if (language === "zh-CN") {
    return record.error ?? t("detail.logTab.outcome.failed");
  }
  if (!record.error || CJK_CHAR_RE.test(record.error)) {
    return t("detail.logTab.outcome.failed");
  }
  return record.error;
}

/**
 * 判断诊断结果是否包含可展示的有效信息（避免在无诊断结论时打扰一键回滚主流程）。
 */
export function hasActionableCrashDiagnosis(diagnosis: CrashDiagnosis | null): boolean {
  if (!diagnosis) return false;
  return (
    diagnosis.kind !== "unknown" ||
    Boolean(diagnosis.rule) ||
    Boolean(diagnosis.summary?.trim()) ||
    diagnosis.suspects.some((s) => s.trim().length > 0) ||
    Boolean(diagnosis.evidence?.trim())
  );
}

/**
 * 解析诊断副提示：如果已有针对具体规则的详细说明，则不再重复通用提示；外挂只读实例的文件修复给出专属说明。
 */
export function resolveCrashDiagnosisHint(
  diagnosis: Pick<CrashDiagnosis, "kind" | "rule" | "summary">,
  language: string,
  canRepairFiles: boolean,
  t: TFunction,
): string | null {
  const kind = diagnosis.kind;
  const hasSpecificSummary =
    Boolean(diagnosis.rule) || (language === "zh-CN" && Boolean(diagnosis.summary));
  if (hasSpecificSummary && kind !== "unknown" && !(kind === "files" && !canRepairFiles)) {
    return null;
  }
  return t(
    kind === "files" && !canRepairFiles ? "diagnostics.files.linked" : `diagnostics.${kind}.hint`,
  );
}

/**
 * 对即将复制到剪贴板的崩溃文本做二次兜底脱敏：
 * 剥离本机绝对路径（含 `file:/`/`file://`/`file:///`、JSON 双反斜杠、Windows/UNC、POSIX 目录）、
 * 令牌、XBL3.0 票据、环境变量密钥、JVM 代理凭据与大小写联机房间码，同时保留 Java 类名与帧信息。
 */
export function sanitizeCrashText(raw: string): string {
  return raw
    .replace(/\r\n?/g, "\n")
    .replace(
      /(--(?:access_?token|client_?id|client_?secret|xuid|session|network[-_]?secret)(?:\s*=\s*|\s+))(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;)\]]+)/gi,
      "$1<REDACTED>",
    )
    .replace(/\b(XBL3\.0\s+x=)[^\s"',)\]]+/gi, "$1<REDACTED>")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer <REDACTED>")
    .replace(/\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\b/g, "<REDACTED_TOKEN>")
    .replace(
      /(-D(?:https?\.proxyPassword|socksProxyPassword|https?\.proxyUser|java\.net\.socks\.(?:username|password)|user\.home|user\.name)\s*=\s*)\S+/gi,
      "$1<REDACTED>",
    )
    .replace(/\b([a-z][a-z0-9+.-]*:\/\/)([^\s/@]+@)/gi, "$1<REDACTED>@")
    .replace(
      /(\b(?:access_?token|refresh_?token|session_?token|id_?token|identity_?token|rps_?ticket|code_?verifier|client_?secret|et_network_secret|network_?secret|pass_?token|gate_?token|x-api-key|api[-_]?key|secret|password|authorization|cookie)["']?\s*[:=]\s*["']?)([^\s,;'"}\]]+)/gi,
      "$1<REDACTED>",
    )
    .replace(/\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,})\b/g, "<REDACTED_TOKEN>")
    .replace(/\bLUMI-[A-Z0-9]{4}(?:-[A-Z0-9]{4})+\b/gi, "<REDACTED_ROOM>")
    .replace(/(["'`])(?:jar:)?file:\/+[^\r\n<>!]+?(?=!|\1)/gi, (match, quote: string) =>
      match.toLowerCase().startsWith(`${quote}jar:`) ? `${quote}jar:<PATH>` : `${quote}<PATH>`,
    )
    .replace(/(["'`])[A-Za-z]:(?:\\\\|[\\/])[^"'`<>\r\n]+?\1/gi, "$1<PATH>$1")
    .replace(
      /(["'`])\/(?:Users|home|root|Volumes|mnt|media|private|var|tmp|opt|Library|Applications)\/[^"'`<>\r\n]+?\1/g,
      "$1<PATH>$1",
    )
    .replace(FILE_URI_RE, "<PATH>")
    .replace(WIN_ESCAPED_PATH_RE, "<PATH>")
    .replace(WIN_BACKSLASH_PATH_RE, "<PATH>")
    .replace(WIN_SLASH_PATH_RE, "<PATH>")
    .replace(/(?<![A-Za-z0-9_:\\])\\\\[A-Za-z0-9._-]+\\[^\s"'`<>|;)\]]+/g, "<PATH>")
    .replace(POSIX_HOME_OR_SYS_PATH_RE, "<PATH>")
    .trim();
}

/**
 * 组装适合粘贴到玩家群、GitHub Issue 或 AI 排错的脱敏崩溃纯文本摘要（不含任何本机路径、账号与令牌）。
 */
export function buildRedactedCrashSummary({
  diagnosis,
  context,
  language,
  canRepairFiles = true,
  t,
}: {
  diagnosis: CrashDiagnosis;
  context?: CrashSummaryContext;
  language: string;
  canRepairFiles?: boolean;
  t: TFunction;
}): string {
  const lines: string[] = [t("diagnostics.summaryTemplate.header")];

  if (context) {
    const envParts = [context.gameVersion, context.loader, ...(context.auxiliaryLoaders ?? [])]
      .filter((part): part is string => Boolean(part?.trim()))
      .map(sanitizeCrashText);
    if (envParts.length > 0) {
      lines.push(t("diagnostics.summaryTemplate.env", { value: envParts.join(" · ") }));
    }

    const runtimeParts: string[] = [];
    if (context.javaVersion?.trim()) {
      runtimeParts.push(
        t("detail.logTab.java", { version: sanitizeCrashText(context.javaVersion) }),
      );
    }
    if (context.memoryMb != null && context.memoryMb > 0) {
      runtimeParts.push(t("detail.logTab.memory", { memory: memoryText(context.memoryMb) }));
    }
    if (context.exitCode != null) {
      runtimeParts.push(t("diagnostics.summaryTemplate.exitCode", { code: context.exitCode }));
    }
    if (runtimeParts.length > 0) {
      lines.push(t("diagnostics.summaryTemplate.runtime", { value: runtimeParts.join(" · ") }));
    }

    if (context.mods && context.mods.length > 0) {
      const total = context.mods.length;
      const enabled = context.mods.filter((mod) => mod.enabled).length;
      lines.push(
        enabled === total
          ? t("diagnostics.summaryTemplate.modsAllEnabled", { total })
          : t("diagnostics.summaryTemplate.mods", { enabled, total }),
      );
    }
  }

  const headline = sanitizeCrashText(resolveCrashDiagnosisHeadline(diagnosis, language, t));
  lines.push(t("diagnostics.summaryTemplate.diagnosis", { value: headline }));

  const hint = resolveCrashDiagnosisHint(diagnosis, language, canRepairFiles, t);
  if (hint) {
    lines.push(t("diagnostics.summaryTemplate.advice", { value: sanitizeCrashText(hint) }));
  }

  const suspects = diagnosis.suspects
    .map((item) => sanitizeCrashText(item))
    .filter((item) => item.length > 0);
  if (suspects.length > 0) {
    lines.push(t("diagnostics.summaryTemplate.suspects", { value: suspects.join(", ") }));
  }

  if (diagnosis.evidence?.trim()) {
    const normalized = sanitizeCrashText(diagnosis.evidence).replace(/\s*\n\s*/g, " | ");
    const clipped =
      normalized.length > MAX_SUMMARY_EVIDENCE_CHARS
        ? `${normalized.slice(0, MAX_SUMMARY_EVIDENCE_CHARS).trimEnd()}…`
        : normalized;
    if (clipped.length > 0) {
      lines.push(t("diagnostics.summaryTemplate.evidence", { value: clipped }));
    }
  }

  return lines.join("\n");
}
