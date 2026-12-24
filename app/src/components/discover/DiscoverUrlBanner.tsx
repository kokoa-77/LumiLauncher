import { ArrowRight, Link2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Notice";
import { Tag } from "@/components/ui/Tag";
import { type ParsedResourceUrl, parseResourceUrl } from "@/lib/parseResourceUrl";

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
