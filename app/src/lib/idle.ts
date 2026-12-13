/**
 * 在浏览器空闲时段调度非关键任务，兼容缺少 `requestIdleCallback` 的 WebKit 内核（如 macOS / Linux WebView）。
 * 返回清理函数，用于取消尚未执行的调度。
 */
export function scheduleIdle(callback: () => void, timeoutMs?: number): () => void {
  if (typeof window === "undefined") {
    return () => {};
  }

  let cancelled = false;
  const run = () => {
    if (!cancelled) callback();
  };

  if (typeof window.requestIdleCallback === "function") {
    const id = window.requestIdleCallback(
      run,
      timeoutMs === undefined ? undefined : { timeout: timeoutMs },
    );
    return () => {
      cancelled = true;
      if (typeof window.cancelIdleCallback === "function") {
        window.cancelIdleCallback(id);
      }
    };
  }

  const timerId = window.setTimeout(run, 0);
  return () => {
    cancelled = true;
    window.clearTimeout(timerId);
  };
}
