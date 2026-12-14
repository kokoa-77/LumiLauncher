import { CommandError } from "./api";
import { commands } from "./bindings";

const FLUSH_INTERVAL_MS = 60_000;
const BATCH_FLUSH_COUNT = 10;
const MAX_SUMMARY_CHARS = 256;

type FrontendErrorSource = "react_boundary" | "unhandled_rejection" | "window_error";

let buffer: Record<string, number> = {};
let bufferedTotal = 0;

function formatSummary(error: unknown): { code: string; summary: string } {
  if (error instanceof CommandError) {
    const text = `${error.rawMessage}${error.detail ? ` (${error.detail})` : ""}`;
    return { code: error.code.slice(0, 64), summary: text.slice(0, MAX_SUMMARY_CHARS) };
  }
  if (error instanceof Error) {
    const code = (error.name || "Error").slice(0, 64);
    const text = `${error.name}: ${error.message}`;
    return { code, summary: text.slice(0, MAX_SUMMARY_CHARS) };
  }
  return { code: "unknown", summary: String(error).slice(0, MAX_SUMMARY_CHARS) };
}

/** 上报未捕获的前端渲染或脚本异常（静默降级，绝不再次抛错或弹出提示）。 */
export function reportFrontendError(
  source: FrontendErrorSource,
  boundary: string,
  error: unknown,
): void {
  const { code, summary } = formatSummary(error);
  commands
    .telemetryReportError(source, boundary.slice(0, 64), code, summary)
    .catch((err: unknown) => {
      console.debug("telemetry error report skipped", err);
    });
}

/** 将路由路径归一为不含实例/项目 ID 的脱敏功能标识。 */
export function normalizeRouteFeature(pathname: string): string | null {
  const path = pathname.trim();
  if (path === "/" || path === "") return "page_home";
  if (path === "/instances") return "page_instances";
  if (path.startsWith("/instances/")) return "page_instance_detail";
  if (path === "/discover") return "page_discover";
  if (path.startsWith("/discover/")) return "page_project";
  if (path === "/lab") return "page_lab";
  if (path.startsWith("/lab/")) {
    const rawTool = path.slice("/lab/".length).split("/")[0] ?? "";
    const tool = rawTool.replace(/[^a-zA-Z0-9_.-]/g, "").slice(0, 32);
    return tool ? `lab_${tool}` : "page_lab";
  }
  if (path === "/link" || path.startsWith("/link/")) return "page_link";
  return null;
}

const HAN_RE = /[\u4e00-\u9fff]/;

/**
 * 分类资源中心一次有效搜索的匿名功能计数键，绝不采集原始搜索词：
 * - 中文查询：`discover_search_zh` + (`discover_search_zh_dict_hit` | `discover_search_zh_dict_miss`) + 零命中时的 `discover_search_zh_zero`
 * - 非中文查询：`discover_search_non_zh` + 零命中时的 `discover_search_zero`
 */
export function classifyDiscoverSearchFeatures({
  query,
  dictHit,
  resultCount,
}: {
  query: string;
  dictHit: boolean;
  resultCount: number;
}): string[] {
  const trimmed = query.trim();
  if (!trimmed) return [];
  if (HAN_RE.test(trimmed)) {
    const keys = [
      "discover_search_zh",
      dictHit ? "discover_search_zh_dict_hit" : "discover_search_zh_dict_miss",
    ];
    if (resultCount === 0) keys.push("discover_search_zh_zero");
    return keys;
  }
  const keys = ["discover_search_non_zh"];
  if (resultCount === 0) keys.push("discover_search_zero");
  return keys;
}

export function trackFeature(key: string): void {
  const clean = key.replace(/[^a-zA-Z0-9_.-]/g, "").slice(0, 48);
  if (!clean) return;
  buffer[clean] = (buffer[clean] ?? 0) + 1;
  bufferedTotal += 1;
  if (bufferedTotal >= BATCH_FLUSH_COUNT) {
    flushFeatureUsage();
  }
}

export function flushFeatureUsage(): void {
  if (bufferedTotal === 0) return;
  const payload = buffer;
  buffer = {};
  bufferedTotal = 0;
  commands.telemetryTrackFeatures(payload).catch((err: unknown) => {
    console.debug("telemetry feature flush skipped", err);
  });
}

export function resetFeatureTrackerForTest(): void {
  buffer = {};
  bufferedTotal = 0;
}

interface SubscribableRouter {
  state: { location: { pathname: string } };
  subscribe: (listener: (state: { location: { pathname: string } }) => void) => () => void;
}

export function installFeatureTracker(router: SubscribableRouter): () => void {
  let lastPath = router.state.location.pathname;
  const initialKey = normalizeRouteFeature(lastPath);
  if (initialKey) trackFeature(initialKey);

  const unsubscribe = router.subscribe((next) => {
    const path = next.location.pathname;
    if (path === lastPath) return;
    lastPath = path;
    const key = normalizeRouteFeature(path);
    if (key) trackFeature(key);
  });

  const timer = window.setInterval(flushFeatureUsage, FLUSH_INTERVAL_MS);
  const onUnload = () => flushFeatureUsage();
  window.addEventListener("pagehide", onUnload);
  window.addEventListener("beforeunload", onUnload);

  return () => {
    unsubscribe();
    window.clearInterval(timer);
    window.removeEventListener("pagehide", onUnload);
    window.removeEventListener("beforeunload", onUnload);
    flushFeatureUsage();
  };
}
