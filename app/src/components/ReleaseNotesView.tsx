import { openUrl } from "@tauri-apps/plugin-opener";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import {
  type InlineToken,
  parseReleaseBlocks,
  splitBilingualReleaseNotes,
} from "@/lib/releaseNotes";
import { reportError } from "@/lib/report";

function renderInline(tokens: InlineToken[], keyPrefix: string) {
  return tokens.map((token, idx) => {
    const key = `${keyPrefix}-${idx}`;
    switch (token.type) {
      case "code":
        return (
          <code
            key={key}
            className="rounded-badge bg-surface-chip px-1 py-0.5 font-mono text-2xs text-fg"
          >
            {token.value}
          </code>
        );
      case "bold":
        return (
          <strong key={key} className="font-semibold text-fg">
            {token.children.map((child, childIdx) =>
              child.type === "code" ? (
                <code
                  key={`${key}-c-${childIdx}`}
                  className="rounded-badge bg-surface-chip px-1 py-0.5 font-mono text-2xs text-fg"
                >
                  {child.value}
                </code>
              ) : (
                <span key={`${key}-t-${childIdx}`}>{child.value}</span>
              ),
            )}
          </strong>
        );
      case "link":
        return (
          <button
            key={key}
            type="button"
            onClick={() =>
              openUrl(token.href).catch((error: unknown) => reportError(error, "打开更新说明链接"))
            }
            className="cursor-pointer text-accent underline underline-offset-2 transition-colors hover:text-accent/80"
          >
            {token.label}
          </button>
        );
      default:
        return <span key={key}>{token.value}</span>;
    }
  });
}

/** 安全渲染双语 Release Notes Markdown（零 HTML 解析、仅放行 `https://` 外链）。 */
export function ReleaseNotesView({ body }: { body: string }) {
  const { i18n } = useTranslation();
  const blocks = useMemo(
    () => parseReleaseBlocks(splitBilingualReleaseNotes(body, i18n.language)),
    [body, i18n.language],
  );

  if (blocks.length === 0) return null;

  return (
    <div className="flex flex-col gap-1.5 text-fg-muted text-xs leading-relaxed">
      {blocks.map((block, idx) => {
        const key = `b-${idx}`;
        switch (block.type) {
          case "h3":
            return (
              <h4 key={key} className="mt-1 font-semibold text-fg text-xs first:mt-0">
                {renderInline(block.tokens, key)}
              </h4>
            );
          case "quote":
            return (
              <blockquote
                key={key}
                className="border-line border-l-2 pl-2.5 text-fg-muted text-2xs leading-relaxed"
              >
                {renderInline(block.tokens, key)}
              </blockquote>
            );
          case "li":
            return (
              <div key={key} className="flex gap-1.5 pl-1">
                <span aria-hidden className="mt-1.5 size-1 shrink-0 rounded-pill bg-fg-muted/70" />
                <span className="min-w-0 flex-1 break-words">
                  {renderInline(block.tokens, key)}
                </span>
              </div>
            );
          default:
            return (
              <p key={key} className="break-words">
                {renderInline(block.tokens, key)}
              </p>
            );
        }
      })}
    </div>
  );
}
