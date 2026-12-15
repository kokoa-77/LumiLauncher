import { Plus, Trash2 } from "lucide-react";
import { type FormEvent, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { LinkNodeRegion, Settings } from "@/lib/bindings";
import { MAX_CUSTOM_NODES, validateLinkNodeUrl } from "@/lib/linkNodeUrl";
import { Button } from "../ui/Button";
import { TextInput } from "../ui/Field";
import { IconButton } from "../ui/IconButton";
import { Select } from "../ui/Select";
import { Switch } from "../ui/Switch";
import { Tag } from "../ui/Tag";
import { Group, Row, StackedRow, type UpdateSettings } from "./parts";

const PLAYER_COUNTS = Array.from({ length: 16 }, (_, index) => index + 1);

/** 设置「联机」一栏：隐私模式、只直连、人数上限与本机自定义中转节点列表。 */
export function LinkSettings({ settings, update }: { settings: Settings; update: UpdateSettings }) {
  const { t } = useTranslation();
  const link = settings.link;
  const nodes = link.customNodes;
  const [draft, setDraft] = useState("");
  const [errorKey, setErrorKey] = useState<string | null>(null);

  const playerOptions = useMemo(
    () =>
      PLAYER_COUNTS.map((count) => ({
        value: String(count),
        label: t("settings.linkPage.playersCount", { count }),
      })),
    [t],
  );
  const nodeRegionOptions = useMemo<{ value: LinkNodeRegion; label: string }[]>(
    () => [
      { value: "auto", label: t("settings.linkPage.nodeRegionOption.auto") },
      { value: "global", label: t("settings.linkPage.nodeRegionOption.global") },
      { value: "chinaMainland", label: t("settings.linkPage.nodeRegionOption.chinaMainland") },
    ],
    [t],
  );
  const directOnlyActive = link.directOnly && !link.privacyMode;

  const setLink = (patch: Partial<Settings["link"]>) =>
    update((s) => ({ ...s, link: { ...s.link, ...patch } }));

  const addNode = (event?: FormEvent) => {
    event?.preventDefault();
    if (nodes.length >= MAX_CUSTOM_NODES) {
      setErrorKey("limit");
      return;
    }
    const result = validateLinkNodeUrl(draft);
    if (!result.ok) {
      setErrorKey(result.code);
      return;
    }
    if (nodes.includes(result.normalized)) {
      setErrorKey("duplicate");
      return;
    }
    setLink({ customNodes: [...nodes, result.normalized] });
    setDraft("");
    setErrorKey(null);
  };

  const removeNode = (target: string) => {
    setLink({ customNodes: nodes.filter((item) => item !== target) });
    if (errorKey === "limit") setErrorKey(null);
  };

  return (
    <div className="flex flex-col gap-6">
      <Group title={t("settings.linkPage.connectionGroup")}>
        <Row
          label={t("settings.linkPage.privacyMode")}
          hint={t("settings.linkPage.privacyModeHint")}
          control={
            <Switch
              label={t("settings.linkPage.privacyMode")}
              checked={link.privacyMode}
              onChange={(privacyMode) => setLink({ privacyMode })}
            />
          }
        />
        <Row
          label={t("settings.linkPage.directOnly")}
          hint={
            link.privacyMode
              ? t("settings.linkPage.directOnlyOverriddenHint")
              : t("settings.linkPage.directOnlyHint")
          }
          control={
            <Switch
              label={t("settings.linkPage.directOnly")}
              checked={link.directOnly}
              disabled={link.privacyMode}
              onChange={(directOnly) => setLink({ directOnly })}
            />
          }
        />
        <Row
          label={t("settings.linkPage.nodeRegion")}
          hint={
            directOnlyActive
              ? t("settings.linkPage.nodeRegionDirectHint")
              : t("settings.linkPage.nodeRegionHint")
          }
          control={
            <div className="w-44">
              <Select
                label={t("settings.linkPage.nodeRegion")}
                value={link.nodeRegion}
                options={nodeRegionOptions}
                disabled={directOnlyActive}
                onChange={(nodeRegion) => setLink({ nodeRegion: nodeRegion as LinkNodeRegion })}
              />
            </div>
          }
        />
        <Row
          label={t("settings.linkPage.maxPlayers")}
          hint={t("settings.linkPage.maxPlayersHint")}
          control={
            <div className="w-36">
              <Select
                label={t("settings.linkPage.maxPlayers")}
                value={String(link.maxPlayers)}
                options={playerOptions}
                onChange={(value) => {
                  const parsed = Number.parseInt(value, 10);
                  if (Number.isInteger(parsed) && parsed >= 1 && parsed <= 16) {
                    setLink({ maxPlayers: parsed });
                  }
                }}
              />
            </div>
          }
        />
      </Group>

      <Group
        title={t("settings.linkPage.nodesGroup")}
        badge={<Tag tone="neutral">{`${nodes.length} / ${MAX_CUSTOM_NODES}`}</Tag>}
      >
        <StackedRow
          label={t("settings.linkPage.nodesLabel")}
          hint={t("settings.linkPage.nodesHint")}
        >
          <form onSubmit={addNode} className="flex flex-wrap items-center gap-2">
            <div className="min-w-52 flex-1">
              <TextInput
                value={draft}
                onChange={(event) => {
                  setDraft(event.target.value);
                  if (errorKey) setErrorKey(null);
                }}
                placeholder="tcp://example.com:11010"
                aria-label={t("settings.linkPage.nodesInputLabel")}
                spellCheck={false}
                autoComplete="off"
                className="font-mono text-xs"
              />
            </div>
            <Button
              type="submit"
              variant="secondary"
              disabled={nodes.length >= MAX_CUSTOM_NODES || draft.trim().length === 0}
            >
              <Plus className="size-4" aria-hidden />
              {t("settings.linkPage.addNode")}
            </Button>
          </form>
          {errorKey && (
            <p className="text-danger text-xs" role="alert">
              {t(`settings.linkPage.nodeError.${errorKey}`)}
            </p>
          )}
          {nodes.length === 0 && (
            <p className="text-fg-muted text-xs">{t("settings.linkPage.nodesEmpty")}</p>
          )}
        </StackedRow>
        {nodes.map((node) => (
          <div key={node} className="flex min-h-11 items-center justify-between gap-3 px-5 py-2">
            <span className="min-w-0 flex-1 truncate font-mono text-fg text-xs">{node}</span>
            <IconButton
              size="sm"
              variant="ghost"
              danger
              label={t("settings.linkPage.removeNode")}
              onClick={() => removeNode(node)}
            >
              <Trash2 className="size-4" aria-hidden />
            </IconButton>
          </div>
        ))}
      </Group>
    </div>
  );
}
