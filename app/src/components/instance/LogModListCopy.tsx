import { Copy, RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import type { RecordedMod } from "@/lib/bindings";
import { reportError } from "@/lib/report";
import { isActive, useGameStore } from "@/stores/game";

export function formatRecordedMods(mods: RecordedMod[], format: "plain" | "markdown"): string {
  return mods
    .map((mod) => {
      if (format === "markdown") {
        const version = mod.version ? ` \`${mod.version}\`` : "";
        const disabled = mod.enabled ? "" : " *(disabled)*";
        return `- **${mod.title}**${version} (\`${mod.fileName}\`)${disabled}`;
      }
      const version = mod.version ? ` (${mod.version})` : "";
      const disabled = mod.enabled ? "" : " [disabled]";
      return `${mod.title}${version} [${mod.fileName}]${disabled}`;
    })
    .join("\n");
}

export function LogModCopyActions({ mods }: { mods: RecordedMod[] }) {
  const { t } = useTranslation();
  const copy = (format: "plain" | "markdown") => {
    const text = formatRecordedMods(mods, format);
    navigator.clipboard
      .writeText(text)
      .then(() => toast.success(t("detail.logTab.modsCopied", { n: mods.length })))
      .catch((error: unknown) => reportError(error, "复制模组清单"));
  };
  return (
    <>
      <Button
        variant="secondary"
        size="sm"
        disabled={mods.length === 0}
        onClick={() => copy("plain")}
      >
        <Copy className="size-4" aria-hidden />
        {t("detail.logTab.copyModsPlain")}
      </Button>
      <Button
        variant="secondary"
        size="sm"
        disabled={mods.length === 0}
        onClick={() => copy("markdown")}
      >
        <Copy className="size-4" aria-hidden />
        {t("detail.logTab.copyModsMarkdown")}
      </Button>
    </>
  );
}

export function PlayAgainButton({ instanceId }: { instanceId: string }) {
  const { t } = useTranslation();
  const active = useGameStore((s) => isActive(s.sessions[instanceId]));
  const launch = useGameStore((s) => s.launch);
  if (active) return null;
  return (
    <Button variant="secondary" size="sm" onClick={() => void launch(instanceId)}>
      <RotateCw className="size-4" aria-hidden />
      {t("detail.logTab.playAgain")}
    </Button>
  );
}
