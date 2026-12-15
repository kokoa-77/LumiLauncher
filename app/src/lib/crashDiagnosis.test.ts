import { beforeEach, describe, expect, it } from "vitest";
import type { CrashDiagnosis } from "./bindings";
import { resolveCrashDiagnosisHeadline, resolveFailedRecordDetail } from "./crashDiagnosis";
import i18n, { setLanguagePreference } from "./i18n";

const CJK_RE = /[\u4e00-\u9fff]/;

function makeDiagnosis(partial: Partial<CrashDiagnosis>): CrashDiagnosis {
  return {
    kind: "unknown",
    rule: null,
    summary: "这是后端返回的中文摘要",
    evidence: null,
    suspects: [],
    ...partial,
  };
}

describe("resolveCrashDiagnosisHeadline", () => {
  beforeEach(async () => {
    await setLanguagePreference("en");
  });

  it("localizes every diagnosis rule in English without leaking backend Chinese summaries", () => {
    const cases: CrashDiagnosis[] = [
      makeDiagnosis({ rule: "gpu_driver_crash", suspects: ["igxelpicd64.dll"] }),
      makeDiagnosis({ rule: "gpu_driver_crash", suspects: ["atio6axx.dll"] }),
      makeDiagnosis({ rule: "gpu_driver_crash", suspects: ["nvoglv64.dll"] }),
      makeDiagnosis({ rule: "gpu_driver_crash", suspects: [] }),
      makeDiagnosis({ rule: "jvm_native_crash" }),
      makeDiagnosis({ kind: "java", rule: "asm_class_version", suspects: [] }),
      makeDiagnosis({ kind: "java", rule: "asm_class_version", suspects: ["sodium.jar"] }),
      makeDiagnosis({ kind: "conflict", rule: "mixin_version_conflict", suspects: [] }),
      makeDiagnosis({ kind: "conflict", rule: "mixin_version_conflict", suspects: ["LiteLoader"] }),
      makeDiagnosis({
        kind: "java",
        rule: "java_runtime_incompatible",
        evidence: "java 17 needed",
      }),
      makeDiagnosis({
        kind: "java",
        rule: "java_runtime_incompatible",
        evidence: "class java.net.URLClassLoader cannot be cast",
      }),
      makeDiagnosis({ kind: "memory", rule: "out_of_memory" }),
      makeDiagnosis({ kind: "conflict", rule: "javaagent_missing" }),
      makeDiagnosis({ kind: "dependency", rule: "missing_dependency" }),
      makeDiagnosis({ kind: "conflict", rule: "mixin_apply_failed", suspects: [] }),
      makeDiagnosis({ kind: "conflict", rule: "mixin_apply_failed", suspects: ["iris.jar"] }),
      makeDiagnosis({ kind: "conflict", rule: "mod_conflict" }),
      makeDiagnosis({ kind: "files", rule: "malformed_json" }),
      makeDiagnosis({ kind: "conflict", rule: "zero_mods_discovered" }),
      makeDiagnosis({ kind: "files", rule: "corrupt_files" }),
      makeDiagnosis({ kind: "quickPlay", rule: "quick_play_crash" }),
      makeDiagnosis({ kind: "unknown", rule: "network_timeout" }),
      makeDiagnosis({ kind: "java", rule: null }),
    ];

    const t = i18n.getFixedT("en");
    for (const item of cases) {
      const headline = resolveCrashDiagnosisHeadline(item, "en", t);
      expect(headline.trim().length).toBeGreaterThan(0);
      expect(CJK_RE.test(headline), `CJK leaked for rule ${item.rule}: ${headline}`).toBe(false);
    }

    expect(
      resolveCrashDiagnosisHeadline(
        makeDiagnosis({ rule: "gpu_driver_crash", suspects: ["nvoglv64.dll"] }),
        "en",
        t,
      ),
    ).toContain("NVIDIA");
    expect(
      resolveCrashDiagnosisHeadline(
        makeDiagnosis({ kind: "java", rule: "asm_class_version", suspects: ["sodium.jar"] }),
        "en",
        t,
      ),
    ).toContain("sodium.jar");
  });

  it("keeps dynamic backend summary in Simplified Chinese and falls back when null", async () => {
    await setLanguagePreference("zh-CN");
    const t = i18n.getFixedT("zh-CN");

    expect(
      resolveCrashDiagnosisHeadline(
        makeDiagnosis({ kind: "java", rule: "asm_class_version", summary: "需要 Java 21" }),
        "zh-CN",
        t,
      ),
    ).toBe("需要 Java 21");

    expect(
      resolveCrashDiagnosisHeadline(
        makeDiagnosis({ kind: "java", rule: "asm_class_version", summary: null }),
        "zh-CN",
        t,
      ),
    ).toBe(t("diagnostics.java.title"));
  });
});

describe("resolveFailedRecordDetail", () => {
  it("resolves errorCode via backendErrors in English and hides legacy Chinese record.error", async () => {
    await setLanguagePreference("en");
    const t = i18n.getFixedT("en");

    expect(
      resolveFailedRecordDetail(
        { errorCode: "auth.no_account", error: "请先登录微软账号" },
        "en",
        t,
      ),
    ).toBe(t("error.backend.auth.no_account"));

    expect(
      resolveFailedRecordDetail({ errorCode: null, error: "启动时发生未知中文错误" }, "en", t),
    ).toBe(t("detail.logTab.outcome.failed"));

    expect(
      resolveFailedRecordDetail({ errorCode: null, error: "Process exited unexpectedly" }, "en", t),
    ).toBe("Process exited unexpectedly");
  });

  it("returns original error message in Simplified Chinese", async () => {
    await setLanguagePreference("zh-CN");
    const t = i18n.getFixedT("zh-CN");

    expect(
      resolveFailedRecordDetail(
        { errorCode: "auth.no_account", error: "请先登录微软账号" },
        "zh-CN",
        t,
      ),
    ).toBe("请先登录微软账号");

    expect(resolveFailedRecordDetail({ errorCode: null, error: null }, "zh-CN", t)).toBe(
      t("detail.logTab.outcome.failed"),
    );
  });
});
