import { afterEach, describe, expect, it, vi } from "vitest";
import { CommandError } from "./api";
import { commands } from "./bindings";
import {
  classifyDiscoverSearchFeatures,
  flushFeatureUsage,
  normalizeRouteFeature,
  reportFrontendError,
  resetFeatureTrackerForTest,
  trackFeature,
} from "./telemetry";

vi.mock("./bindings", () => ({
  commands: {
    telemetryReportError: vi.fn(),
    telemetryTrackFeatures: vi.fn(),
  },
}));

afterEach(() => {
  vi.resetAllMocks();
  resetFeatureTrackerForTest();
});

describe("frontend telemetry helper", () => {
  it("normalizes routes without leaking instance or project ids", () => {
    expect(normalizeRouteFeature("/")).toBe("page_home");
    expect(normalizeRouteFeature("/instances")).toBe("page_instances");
    expect(normalizeRouteFeature("/instances/my-secret-world-name")).toBe("page_instance_detail");
    expect(normalizeRouteFeature("/discover")).toBe("page_discover");
    expect(normalizeRouteFeature("/discover/modrinth/AANobbMI")).toBe("page_project");
    expect(normalizeRouteFeature("/lab")).toBe("page_lab");
    expect(normalizeRouteFeature("/lab/coord-atlas")).toBe("lab_coord-atlas");
    expect(normalizeRouteFeature("/link")).toBe("page_link");
    expect(normalizeRouteFeature("/dev/components")).toBeNull();
  });

  it("batches feature usage and flushes cleanly", () => {
    vi.mocked(commands.telemetryTrackFeatures).mockResolvedValue(undefined);

    trackFeature("page_home");
    trackFeature("page_home");
    trackFeature("lab_bisect");
    expect(commands.telemetryTrackFeatures).not.toHaveBeenCalled();

    flushFeatureUsage();
    expect(commands.telemetryTrackFeatures).toHaveBeenCalledTimes(1);
    expect(commands.telemetryTrackFeatures).toHaveBeenCalledWith({
      page_home: 2,
      lab_bisect: 1,
    });

    flushFeatureUsage();
    expect(commands.telemetryTrackFeatures).toHaveBeenCalledTimes(1);
  });

  it("reports CommandError and standard Error safely", () => {
    vi.mocked(commands.telemetryReportError).mockResolvedValue(undefined);

    reportFrontendError(
      "react_boundary",
      "ErrorBoundary",
      new CommandError({ code: "launch.failed", message: "启动失败", detail: "stack detail" }),
    );
    expect(commands.telemetryReportError).toHaveBeenCalledWith(
      "react_boundary",
      "ErrorBoundary",
      "launch.failed",
      "启动失败 (stack detail)",
    );

    const longErr = new TypeError("x".repeat(400));
    reportFrontendError("window_error", "window", longErr);
    const secondCall = vi.mocked(commands.telemetryReportError).mock.calls[1];
    expect(secondCall?.[0]).toBe("window_error");
    expect(secondCall?.[2]).toBe("TypeError");
    expect(secondCall?.[3].length).toBe(256);
  });

  it("classifies Chinese and non-Chinese search outcomes without query text", () => {
    expect(
      classifyDiscoverSearchFeatures({ query: "   ", dictHit: false, resultCount: 0 }),
    ).toEqual([]);
    expect(
      classifyDiscoverSearchFeatures({ query: "机械动力", dictHit: true, resultCount: 12 }),
    ).toEqual(["discover_search_zh", "discover_search_zh_dict_hit"]);
    expect(
      classifyDiscoverSearchFeatures({ query: "冷门神级模组", dictHit: false, resultCount: 0 }),
    ).toEqual(["discover_search_zh", "discover_search_zh_dict_miss", "discover_search_zh_zero"]);
    expect(
      classifyDiscoverSearchFeatures({ query: "sodium", dictHit: false, resultCount: 5 }),
    ).toEqual(["discover_search_non_zh"]);
    expect(
      classifyDiscoverSearchFeatures({ query: "nonexistentxyz", dictHit: false, resultCount: 0 }),
    ).toEqual(["discover_search_non_zh", "discover_search_zero"]);
  });
});
