import { afterEach, describe, expect, it, vi } from "vitest";
import { scheduleIdle } from "./idle";

describe("scheduleIdle", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("在非浏览器环境（window 未定义）安全返回空清理函数", () => {
    vi.stubGlobal("window", undefined);
    const cb = vi.fn();
    const dispose = scheduleIdle(cb, 1200);
    expect(() => dispose()).not.toThrow();
    expect(cb).not.toHaveBeenCalled();
  });

  it("支持原生 requestIdleCallback 时优先使用并支持取消", () => {
    const req = vi.fn().mockReturnValue(42);
    const cancel = vi.fn();
    vi.stubGlobal("window", {
      requestIdleCallback: req,
      cancelIdleCallback: cancel,
      setTimeout,
      clearTimeout,
    });

    const cb = vi.fn();
    const dispose = scheduleIdle(cb, 1200);
    expect(req).toHaveBeenCalledWith(expect.any(Function), { timeout: 1200 });

    dispose();
    expect(cancel).toHaveBeenCalledWith(42);
    // 即使原生回调稍后被触发，取消标志也阻止其执行
    const wrapped = req.mock.calls[0]?.[0] as (() => void) | undefined;
    wrapped?.();
    expect(cb).not.toHaveBeenCalled();
  });

  it("缺少 requestIdleCallback 时降级为 setTimeout 且取消安全不抛错", () => {
    vi.useFakeTimers();
    vi.stubGlobal("window", {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
    });

    const runCb = vi.fn();
    scheduleIdle(runCb, 1200);
    expect(runCb).not.toHaveBeenCalled();
    vi.advanceTimersByTime(0);
    expect(runCb).toHaveBeenCalledOnce();

    const cancelledCb = vi.fn();
    const dispose = scheduleIdle(cancelledCb);
    dispose();
    vi.runAllTimers();
    expect(cancelledCb).not.toHaveBeenCalled();
  });

  it("仅缺少 cancelIdleCallback 时清理函数也不会抛出 ReferenceError", () => {
    let scheduled: (() => void) | undefined;
    vi.stubGlobal("window", {
      requestIdleCallback: (fn: () => void) => {
        scheduled = fn;
        return 7;
      },
      setTimeout,
      clearTimeout,
    });

    const cb = vi.fn();
    const dispose = scheduleIdle(cb);
    expect(() => dispose()).not.toThrow();
    scheduled?.();
    expect(cb).not.toHaveBeenCalled();
  });
});
