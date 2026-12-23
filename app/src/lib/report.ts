// 错误兜底：任何没被处理的错误都弹提示 + 写进启动器日志，不白屏、不静默吞掉。
import { toast } from "sonner";
import { CommandError } from "./api";
import { commands } from "./bindings";
import i18n from "./i18n";
import { reportFrontendError } from "./telemetry";

function describe(error: unknown): string {
  if (error instanceof CommandError) {
    return `[${error.code}] ${error.rawMessage}${error.detail ? `（${error.detail}）` : ""}`;
  }
  if (error instanceof Error) return `${error.name}: ${error.message}\n${error.stack ?? ""}`;
  return String(error);
}

/** 只写日志、不弹提示（界面自己把错误显示在原地时用）。 */
export function logError(error: unknown, context: string): void {
  console.error(context, error);
  commands.appLog("error", `${context}：${describe(error)}`).catch((logFailure: unknown) => {
    console.error("写入启动器日志失败", logFailure);
  });
}

/** 给用户看的错误文字：后端给的错误本身就是中文人话，直接用；其他意外错误给统一提示。 */
export function userMessage(error: unknown): string {
  return error instanceof CommandError ? error.message : i18n.t("error.unexpected");
}

/** 格式化用于一键复制的错误详情文本。 */
export function formatErrorDetails(error: unknown, context: string): string {
  return `${context}：${describe(error)}`;
}

/** 上报一个错误：写日志并弹提示。`context` 说明是在做什么时出错的，只写进日志。 */
export function reportError(error: unknown, context: string): void {
  logError(error, context);
  const details = formatErrorDetails(error, context);
  toast.error(userMessage(error), {
    action: {
      label: i18n.t("error.copyDetail"),
      onClick: () => {
        navigator.clipboard
          ?.writeText(details)
          .then(() => toast.success(i18n.t("error.copiedDetail")))
          .catch((copyFailure: unknown) => {
            console.error("复制错误详情失败", copyFailure);
          });
      },
    },
  });
}

const BENIGN_RESIZE_OBSERVER_RE =
  /^ResizeObserver loop (?:completed with undelivered notifications\.?|limit exceeded\.?)$/i;

/** 识别浏览器高频缩放布局时发出的无害 ResizeObserver 规格提醒，避免误弹红条与污染遥测。 */
export function isBenignResizeObserverError(error: unknown): boolean {
  const text = typeof error === "string" ? error : error instanceof Error ? error.message : null;
  return text !== null && BENIGN_RESIZE_OBSERVER_RE.test(text.trim());
}

export function installGlobalErrorHandlers(): void {
  window.addEventListener("error", (event) => {
    const err = event.error ?? event.message;
    if (isBenignResizeObserverError(err) || isBenignResizeObserverError(event.message)) {
      event.preventDefault();
      return;
    }
    reportError(err, "页面脚本错误");
    reportFrontendError("window_error", "window", err);
  });
  window.addEventListener("unhandledrejection", (event) => {
    reportError(event.reason, "未处理的异步错误");
    reportFrontendError("unhandled_rejection", "window", event.reason);
  });
}
