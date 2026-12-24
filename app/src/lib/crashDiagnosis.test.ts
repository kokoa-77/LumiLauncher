import { beforeEach, describe, expect, it } from "vitest";
import type { CrashDiagnosis } from "./bindings";
import {
  buildRedactedCrashSummary,
  hasActionableCrashDiagnosis,
  resolveCrashDiagnosisHeadline,
  resolveFailedRecordDetail,
  sanitizeCrashText,
} from "./crashDiagnosis";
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

describe("hasActionableCrashDiagnosis & redacted crash summary", () => {
  it("recognizes empty unknown diagnosis as non-actionable for silent rollback fallback", () => {
    expect(hasActionableCrashDiagnosis(null)).toBe(false);
    expect(
      hasActionableCrashDiagnosis({
        kind: "unknown",
        rule: null,
        summary: null,
        evidence: null,
        suspects: [],
      }),
    ).toBe(false);
    expect(
      hasActionableCrashDiagnosis({
        kind: "conflict",
        rule: "mod_conflict",
        summary: null,
        evidence: null,
        suspects: [],
      }),
    ).toBe(true);
  });

  it("strips local paths, tokens, and link room codes without corrupting Java class names", () => {
    const dirty = [
      'Failed loading "C:\\Users\\Alice\\My Folder\\.minecraft\\mods\\bad.jar"',
      "and D:\\Games\\mc\\config.json and /Users/alice/Library/mc/log.txt",
      "--accessToken secret123 Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature12345",
      "api_key=ghp_1234567890abcdefghij123456 room=LUMI-ABCD-1234",
      "at net/minecraft/client/Main.main(Main.java:42)",
    ].join(" ");
    const clean = sanitizeCrashText(dirty);
    expect(clean).not.toMatch(/Alice|My Folder|Users|Games|secret123|eyJhbGci|ghp_|LUMI-ABCD/i);
    expect(clean).toContain("<PATH>");
    expect(clean).toContain("<REDACTED>");
    expect(clean).toContain("<REDACTED_ROOM>");
    expect(clean).toContain("net/minecraft/client/Main.main(Main.java:42)");
  });

  it("strips Java file:/ URLs, JSON-escaped paths, lowercase room codes, and extended credentials", () => {
    const cases = [
      "jar:file:/C:/Users/Alice/.minecraft/mods/bad.jar!/com/foo/Bar.class",
      "file:/Users/Alice/Library/Application Support/minecraft/mods/bad.jar at net/minecraft/client/Main.main(Main.java:42)",
      "file:/home/Alice/.minecraft/mods/bad.jar",
      "file://C:/Users/Alice/mods/bad.jar",
      "file://localhost/Users/Alice/mods/bad.jar",
      "(C:\\Program Files (x86)\\Java\\bin\\java.exe)",
      "C:\\\\Users\\\\Alice\\\\My Folder\\\\.minecraft\\\\mods\\\\bad.jar",
      "room=lumi-wx7y-9z2k-m3np-q4rs node=lumi-h-f71cc0f1",
      "--clientId=cid123 --xuid=xuid987 --session token:sessTok:uuid123",
      "ET_NETWORK_SECRET=etSecret99 XBL3.0 x=12345;xboxTok",
    ];
    const clean = sanitizeCrashText(cases.join("\n"));

    for (const leaked of [
      "Alice",
      "Application Support",
      "Program Files",
      "My Folder",
      "wx7y",
      "cid123",
      "xuid987",
      "sessTok",
      "etSecret99",
      "xboxTok",
    ]) {
      expect(clean, `leaked ${leaked}: ${clean}`).not.toContain(leaked);
    }
    expect(clean).toContain("jar:<PATH>!/com/foo/Bar.class");
    expect(clean).toContain("(<PATH>)");
    expect(clean).toContain("at net/minecraft/client/Main.main(Main.java:42)");
    expect(clean).toContain("room=<REDACTED_ROOM>");
    expect(clean).toContain("node=lumi-h-f71cc0f1");
    expect(clean).not.toContain("C:<PATH>");
  });

  it("builds a clean bilingual crash summary with environment, suspects, and sanitized evidence", async () => {
    const diag = makeDiagnosis({
      kind: "conflict",
      rule: "mixin_apply_failed",
      summary: "检测到与 iris.jar 相关的 Mixin 注入失败",
      suspects: ["iris.jar", "sodium.jar"],
      evidence: "Mixin failed in C:\\Users\\Player\\.minecraft\\mods\\iris.jar --accessToken abc",
    });
    const ctx = {
      gameVersion: "1.21.1",
      loader: "Fabric 0.16.9",
      javaVersion: "21.0.5",
      memoryMb: 4096,
      exitCode: -1,
      mods: [{ enabled: true }, { enabled: true }, { enabled: false }],
    };

    await setLanguagePreference("zh-CN");
    const zhSummary = buildRedactedCrashSummary({
      diagnosis: diag,
      context: ctx,
      language: "zh-CN",
      t: i18n.getFixedT("zh-CN"),
    });
    expect(zhSummary).toContain("1.21.1 · Fabric 0.16.9");
    expect(zhSummary).toContain("iris.jar, sodium.jar");
    expect(zhSummary).not.toContain("Player");
    expect(zhSummary).not.toContain("abc");

    await setLanguagePreference("en");
    const enSummary = buildRedactedCrashSummary({
      diagnosis: diag,
      context: ctx,
      language: "en",
      t: i18n.getFixedT("en"),
    });
    expect(enSummary).toContain("Lumi Launcher Crash Summary");
    expect(enSummary).toContain("1.21.1 · Fabric 0.16.9");
    expect(enSummary).not.toMatch(CJK_RE);
    expect(enSummary).not.toContain("Player");
  });
});
