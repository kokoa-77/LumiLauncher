import { toast } from "sonner";
import { afterEach, describe, expect, it, vi } from "vitest";
import { commands } from "./bindings";
import { installGlobalErrorHandlers, isBenignResizeObserverError } from "./report";
import { reportFrontendError } from "./telemetry";

vi.mock("./i18n", () => ({
  default: { t: (key: string) => key },
}));

vi.mock("sonner", () => ({
  toast: { error: vi.fn(), success: vi.fn() },
}));

vi.mock("./bindings", () => ({
  commands: {
    appLog: vi.fn().mockResolvedValue(undefined),
  },
}));

vi.mock("./telemetry", () => ({
  reportFrontendError: vi.fn(),
}));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

function setupWindowListeners() {
  const listeners = new Map<string, (event: Record<string, unknown>) => void>();
  vi.stubGlobal("window", {
    addEventListener: vi.fn((type: string, cb: (event: Record<string, unknown>) => void) => {
      listeners.set(type, cb);
    }),
  });
  installGlobalErrorHandlers();
  return listeners;
}

describe("global error handlers", () => {
  it("recognizes only benign ResizeObserver loop notifications", () => {
    expect(
      isBenignResizeObserverError("ResizeObserver loop completed with undelivered notifications."),
    ).toBe(true);
    expect(
      isBenignResizeObserverError("ResizeObserver loop completed with undelivered notifications"),
    ).toBe(true);
    expect(isBenignResizeObserverError("ResizeObserver loop limit exceeded")).toBe(true);
    expect(
      isBenignResizeObserverError(
        new Error("ResizeObserver loop completed with undelivered notifications."),
      ),
    ).toBe(true);

    expect(isBenignResizeObserverError(new TypeError("ResizeObserver is not a constructor"))).toBe(
      false,
    );
    expect(isBenignResizeObserverError("ReferenceError: x is not defined")).toBe(false);
    expect(isBenignResizeObserverError(null)).toBe(false);
    expect(isBenignResizeObserverError(undefined)).toBe(false);
    expect(isBenignResizeObserverError("")).toBe(false);
  });

  it("ignores benign ResizeObserver loop errors without toast, log, or telemetry", () => {
    const listeners = setupWindowListeners();
    const onError = listeners.get("error");
    const preventDefault = vi.fn();

    onError?.({
      error: null,
      message: "ResizeObserver loop completed with undelivered notifications.",
      preventDefault,
    });

    expect(preventDefault).toHaveBeenCalledTimes(1);
    expect(toast.error).not.toHaveBeenCalled();
    expect(commands.appLog).not.toHaveBeenCalled();
    expect(reportFrontendError).not.toHaveBeenCalled();
  });

  it("reports real window errors normally", () => {
    const listeners = setupWindowListeners();
    const onError = listeners.get("error");
    const preventDefault = vi.fn();
    const err = new TypeError("boom");

    onError?.({
      error: err,
      message: "Uncaught TypeError: boom",
      preventDefault,
    });

    expect(preventDefault).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith(
      "error.unexpected",
      expect.objectContaining({
        action: expect.objectContaining({ label: "error.copyDetail" }),
      }),
    );
    expect(commands.appLog).toHaveBeenCalledTimes(1);
    expect(reportFrontendError).toHaveBeenCalledWith("window_error", "window", err);
  });

  it("reports unhandled rejections normally and supports copying error details", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    const listeners = setupWindowListeners();
    const onRejection = listeners.get("unhandledrejection");
    const reason = new Error("async boom");

    onRejection?.({ reason });

    expect(toast.error).toHaveBeenCalledWith(
      "error.unexpected",
      expect.objectContaining({
        action: expect.objectContaining({ label: "error.copyDetail" }),
      }),
    );
    const toastOptions = vi.mocked(toast.error).mock.calls[0]?.[1];
    const action = toastOptions?.action;
    if (!action || typeof action !== "object" || !("onClick" in action)) {
      throw new Error("expected toast error action with onClick");
    }
    action.onClick({} as React.MouseEvent<HTMLButtonElement>);
    await Promise.resolve();
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("async boom"));
    expect(toast.success).toHaveBeenCalledWith("error.copiedDetail");
    expect(commands.appLog).toHaveBeenCalledTimes(1);
    expect(reportFrontendError).toHaveBeenCalledWith("unhandled_rejection", "window", reason);
  });
});
