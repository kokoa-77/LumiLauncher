import { ArrowRight, Link2 } from "lucide-react";
import { lazy, Suspense } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Notice";
import { Tag } from "@/components/ui/Tag";
import type { ContentItem, ContentKind, InstanceSummary } from "@/lib/bindings";
import type { DiscoverKind } from "@/lib/discover";
import { type ParsedResourceUrl, parseResourceUrl } from "@/lib/parseResourceUrl";

const CuratedBundlesBar = lazy(() => import("./CuratedBundlesBar"));

export function resourceDetailPath(parsed: ParsedResourceUrl, instanceId: string): string {
  const query = new URLSearchParams({ kind: parsed.kind });
  if (instanceId) query.set("instance", instanceId);
  return `/discover/${parsed.source}/${encodeURIComponent(parsed.projectId)}?${query.toString()}`;
}

export function useResourceUrlJump(instanceId: string, clearText: () => void) {
  const navigate = useNavigate();
  const open = (parsed: ParsedResourceUrl) => {
    clearText();
    navigate(resourceDetailPath(parsed, instanceId));
  };
  const handlePaste = (raw: string): boolean => {
    const parsed = parseResourceUrl(raw);
    if (!parsed) return false;
    open(parsed);
    return true;
  };
  return { open, handlePaste };
}

export function DiscoverUrlBanner({
  text,
  onOpen,
}: {
  text: string;
  onOpen: (parsed: ParsedResourceUrl) => void;
}) {
  const { t } = useTranslation();
  const parsed = parseResourceUrl(text);
  if (!parsed) return null;

  const platform = parsed.source === "modrinth" ? "Modrinth" : "CurseForge";
  return (
    <Notice
      tone="info"
      icon={Link2}
      action={
        <Button size="sm" variant="primary" onClick={() => onOpen(parsed)}>
          {t("discover.urlJump.open")}
          <ArrowRight className="size-4" aria-hidden />
        </Button>
      }
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <Tag tone="accent">{platform}</Tag>
        <Tag>{t(`kind.${parsed.kind}`)}</Tag>
        <span className="truncate font-mono text-fg">{parsed.projectId}</span>
      </div>
    </Notice>
  );
}

/** 整合「URL 直达条」与「懒加载开源配方条」，控制 DiscoverPage 行数保持精简。 */
export function DiscoverQuickExtras({
  kind,
  text,
  query,
  instance,
  installed,
  onOpenUrl,
}: {
  kind: DiscoverKind;
  text: string;
  query: string;
  instance: InstanceSummary | null | undefined;
  installed: Partial<Record<ContentKind, ContentItem[]>>;
  onOpenUrl: (parsed: ParsedResourceUrl) => void;
}) {
  const hasUrl = parseResourceUrl(text) !== null;
  const showBundles = (kind === "mod" || kind === "shader") && !query.trim() && !hasUrl;
  return (
    <>
      <DiscoverUrlBanner text={text} onOpen={onOpenUrl} />
      {showBundles && (
        <Suspense fallback={null}>
          <CuratedBundlesBar instance={instance} installed={installed} />
        </Suspense>
      )}
    </>
  );
}
