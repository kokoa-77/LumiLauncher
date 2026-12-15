import type { TFunction } from "i18next";
import { getBackendErrorMessage } from "./backendErrors";
import type { CrashDiagnosis, LaunchRecord } from "./bindings";

const CJK_CHAR_RE = /[\u4e00-\u9fff]/;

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
