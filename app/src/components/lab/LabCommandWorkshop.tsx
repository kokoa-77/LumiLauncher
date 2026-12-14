import { openUrl } from "@tauri-apps/plugin-opener";
import {
  BookmarkPlus,
  BookOpen,
  Check,
  Copy,
  ExternalLink,
  RotateCcw,
  Search,
  Terminal,
  Trash2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { ActionChip } from "@/components/ui/ActionChip";
import { Button } from "@/components/ui/Button";
import { ChoiceCard } from "@/components/ui/ChoiceCard";
import { EmptyState } from "@/components/ui/EmptyState";
import { Field, TextInput } from "@/components/ui/Field";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Switch } from "@/components/ui/Switch";
import { Tag } from "@/components/ui/Tag";
import type { InstanceSummary } from "@/lib/bindings";
import {
  buildCommandPortalWikiUrl,
  buildCommandWikiUrl,
  COMMAND_CATALOG,
  COMMAND_VERSIONS,
  type CommandCategory,
  type CommandSpec,
  type CommandVersion,
  inferCommandVersion,
  type OpLevel,
  SELECTOR_MODIFIERS,
  TARGET_SELECTORS,
} from "@/lib/commandWorkshop/catalog";
import {
  buildCommand,
  type CommandPreset,
  defaultParamsOf,
  deleteCommandPreset,
  findCommandSpec,
  loadCommandPresets,
  saveCommandPreset,
} from "@/lib/commandWorkshop/generator";
import { reportError } from "@/lib/report";

const OP_LEVELS: OpLevel[] = [0, 1, 2, 3, 4];

const VERSION_RANK: Record<CommandVersion, number> = {
  "1.13-1.18.2": 1,
  "1.19-1.20.4": 2,
  "1.20.5-1.21.3": 3,
  "1.21.4+": 4,
};

function opTone(op: OpLevel): "neutral" | "accent" | "success" | "warning" | "danger" {
  switch (op) {
    case 0:
      return "success";
    case 1:
      return "accent";
    case 2:
      return "neutral";
    case 3:
      return "warning";
    case 4:
      return "danger";
  }
}

function applyBaseSelector(current: string, token: string): string {
  const trimmed = current.trim();
  const bracketIdx = trimmed.indexOf("[");
  if (trimmed.startsWith("@") && bracketIdx > 0) {
    return `${token}${trimmed.slice(bracketIdx)}`;
  }
  return token;
}

function applySelectorModifier(current: string, suffix: string): string {
  const trimmed = current.trim() || "@p";
  const inner = suffix.slice(1, -1);
  if (trimmed.includes(inner)) return trimmed;
  if (trimmed.endsWith("]")) {
    return `${trimmed.slice(0, -1)},${inner}]`;
  }
  return `${trimmed}${suffix}`;
}

export function LabCommandWorkshop({ instance }: { instance?: InstanceSummary | null }) {
  const { t, i18n } = useTranslation();
  const isZh = i18n.language.startsWith("zh");

  const [version, setVersion] = useState<CommandVersion>(() =>
    inferCommandVersion(instance?.gameVersion),
  );
  const [category, setCategory] = useState<"all" | CommandCategory>("all");
  const [opFilter, setOpFilter] = useState<"all" | OpLevel>("all");
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(COMMAND_CATALOG[0]?.id ?? "give");
  const [values, setValues] = useState<Record<string, string>>(() =>
    defaultParamsOf(findCommandSpec(COMMAND_CATALOG[0]?.id ?? "give")),
  );
  const [includeSlash, setIncludeSlash] = useState(true);
  const [presetName, setPresetName] = useState("");
  const [presets, setPresets] = useState<CommandPreset[]>(loadCommandPresets);
  const [copied, setCopied] = useState(false);

  // 切换上下文实例时自动同步推荐指令代际
  useEffect(() => {
    setVersion(inferCommandVersion(instance?.gameVersion));
  }, [instance?.gameVersion]);

  const versionOptions = useMemo(
    () =>
      COMMAND_VERSIONS.map((v) => ({
        value: v.id,
        label: isZh ? v.labelZh : v.labelEn,
      })),
    [isZh],
  );

  const categoryOptions = useMemo(
    () => [
      { value: "all" as const, label: t("lab.commands.categories.all") },
      { value: "items" as const, label: t("lab.commands.categories.items") },
      { value: "world" as const, label: t("lab.commands.categories.world") },
      { value: "blocks" as const, label: t("lab.commands.categories.blocks") },
      { value: "entities" as const, label: t("lab.commands.categories.entities") },
      { value: "admin" as const, label: t("lab.commands.categories.admin") },
      { value: "utility" as const, label: t("lab.commands.categories.utility") },
    ],
    [t],
  );

  const filteredSpecs = useMemo(() => {
    const q = query.trim().toLowerCase();
    return COMMAND_CATALOG.filter((spec) => {
      if (category !== "all" && spec.category !== category) return false;
      if (opFilter !== "all" && spec.opLevel !== opFilter) return false;
      if (!q) return true;
      return (
        spec.name.toLowerCase().includes(q) ||
        spec.titleZh.toLowerCase().includes(q) ||
        spec.titleEn.toLowerCase().includes(q) ||
        spec.summaryZh.toLowerCase().includes(q) ||
        spec.summaryEn.toLowerCase().includes(q)
      );
    });
  }, [category, opFilter, query]);

  const activeSpec: CommandSpec = useMemo(() => {
    const matched = COMMAND_CATALOG.find((c) => c.id === selectedId);
    if (matched) return matched;
    return filteredSpecs[0] ?? COMMAND_CATALOG[0]!;
  }, [filteredSpecs, selectedId]);

  const generated = useMemo(
    () => buildCommand(activeSpec, version, values, includeSlash),
    [activeSpec, includeSlash, values, version],
  );

  const visibleParams = useMemo(
    () =>
      activeSpec.params.filter((p) => {
        if (!p.minVersion) return true;
        return VERSION_RANK[version] >= VERSION_RANK[p.minVersion];
      }),
    [activeSpec, version],
  );

  const visibleSelectors = useMemo(
    () =>
      TARGET_SELECTORS.filter((sel) => {
        if (!sel.minVersion) return true;
        return VERSION_RANK[version] >= VERSION_RANK[sel.minVersion];
      }),
    [version],
  );

  const hasTargetParam = useMemo(
    () => visibleParams.some((p) => p.type === "target"),
    [visibleParams],
  );

  const primaryTargetKey = useMemo(
    () => visibleParams.find((p) => p.type === "target")?.key ?? "target",
    [visibleParams],
  );

  const selectCommand = (spec: CommandSpec) => {
    setSelectedId(spec.id);
    setValues(defaultParamsOf(spec));
    setCopied(false);
  };

  const handleCopy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      toast.success(t("lab.commands.copiedToast"));
      window.setTimeout(() => setCopied(false), 1800);
    } catch (error) {
      reportError(error, t("lab.commands.copyBtn"));
    }
  };

  const handleSavePreset = () => {
    const fallbackName = `${isZh ? activeSpec.titleZh : activeSpec.titleEn} · ${version}`;
    const name = presetName.trim() || fallbackName;
    const next = saveCommandPreset({
      name,
      commandId: activeSpec.id,
      version,
      values: { ...values },
      command: generated.command,
    });
    setPresets(next);
    setPresetName("");
    toast.success(t("lab.commands.presetSavedToast"));
  };

  const handleApplyPreset = (preset: CommandPreset) => {
    const spec = findCommandSpec(preset.commandId);
    setSelectedId(spec.id);
    setVersion(preset.version);
    setValues({ ...defaultParamsOf(spec), ...preset.values });
    toast.success(t("lab.commands.presetLoadedToast", { name: preset.name }));
  };

  const handleDeletePreset = (id: string) => {
    setPresets(deleteCommandPreset(id));
  };

  const openWiki = (url: string) => {
    openUrl(url).catch((error) => reportError(error, t("lab.commands.wikiBtn")));
  };

  return (
    <div className="flex flex-col gap-5">
      {/* 顶部版本与筛选控制栏 */}
      <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div className="grid min-w-0 flex-1 gap-3 sm:grid-cols-2 lg:max-w-[660px]">
            <Field label={t("lab.commands.versionLabel")}>
              <Select
                label={t("lab.commands.versionLabel")}
                value={version}
                options={versionOptions}
                onChange={(v) => setVersion(v as CommandVersion)}
              />
            </Field>
            <Field label={t("lab.commands.searchLabel")}>
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-3.5 size-4 text-fg-muted" />
                <TextInput
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={t("lab.commands.searchPlaceholder")}
                  className="pl-9"
                />
              </div>
            </Field>
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => openWiki(buildCommandPortalWikiUrl(isZh))}
          >
            <BookOpen className="size-4" />
            {t("lab.commands.portalWikiBtn")}
            <ExternalLink className="size-3 text-fg-muted" />
          </Button>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3">
          <Segmented
            value={category}
            onChange={setCategory}
            options={categoryOptions}
            label={t("lab.commands.categoryFilterLabel")}
            size="sm"
          />
          <div
            role="radiogroup"
            aria-label={t("lab.commands.opFilterLabel")}
            className="flex flex-wrap items-center gap-1.5"
          >
            <ActionChip
              radio
              label={t("lab.commands.opAll")}
              selected={opFilter === "all"}
              onClick={() => setOpFilter("all")}
            />
            {OP_LEVELS.map((lvl) => (
              <ActionChip
                key={lvl}
                radio
                label={`OP ${lvl}`}
                selected={opFilter === lvl}
                onClick={() => setOpFilter(lvl)}
              />
            ))}
          </div>
        </div>
      </section>

      {/* 双栏主体：左侧指令目录，右侧参数表单 + 预览 + 预设 */}
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(280px,340px)_1fr]">
        <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-4">
          <SectionTitle title={t("lab.commands.catalogTitle")} count={filteredSpecs.length} />
          {filteredSpecs.length === 0 ? (
            <EmptyState
              icon={Terminal}
              title={t("lab.commands.emptyTitle")}
              hint={t("lab.commands.emptyHint")}
            />
          ) : (
            <div
              role="radiogroup"
              aria-label={t("lab.commands.catalogTitle")}
              className="flex max-h-[540px] flex-col gap-2 overflow-y-auto pr-1"
            >
              {filteredSpecs.map((spec) => (
                <ChoiceCard
                  key={spec.id}
                  selected={activeSpec.id === spec.id}
                  onClick={() => selectCommand(spec)}
                  className="flex flex-col gap-1 p-3 text-left"
                >
                  <div className="flex items-center justify-between gap-2 pr-5">
                    <span className="truncate font-medium text-fg text-sm">
                      {isZh ? spec.titleZh : spec.titleEn}
                    </span>
                    <Tag tone={opTone(spec.opLevel)}>{`OP ${spec.opLevel}`}</Tag>
                  </div>
                  <p className="line-clamp-2 text-fg-muted text-xs leading-relaxed">
                    {isZh ? spec.summaryZh : spec.summaryEn}
                  </p>
                </ChoiceCard>
              ))}
            </div>
          )}
        </section>

        <div className="flex flex-col gap-5">
          {/* 参数填表区 */}
          <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="font-semibold text-base text-fg">
                    {isZh ? activeSpec.titleZh : activeSpec.titleEn}
                  </h2>
                  <Tag tone={opTone(activeSpec.opLevel)}>
                    {t(`lab.commands.opDesc.${activeSpec.opLevel}`)}
                  </Tag>
                </div>
                <p className="mt-1 text-fg-muted text-xs leading-relaxed">
                  {isZh ? activeSpec.summaryZh : activeSpec.summaryEn}
                </p>
              </div>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => openWiki(buildCommandWikiUrl(activeSpec.wikiSlug, isZh))}
              >
                <BookOpen className="size-4" />
                {t("lab.commands.wikiBtn")}
                <ExternalLink className="size-3 text-fg-muted" />
              </Button>
            </div>

            {hasTargetParam && (
              <div className="lumi-mat-well flex flex-col gap-2.5 rounded-panel p-3.5">
                <div className="font-medium text-fg text-xs">
                  {t("lab.commands.selectorsTitle")}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {visibleSelectors.map((sel) => (
                    <ActionChip
                      key={sel.token}
                      label={isZh ? sel.labelZh : sel.labelEn}
                      trailing="none"
                      onClick={() =>
                        setValues((prev) => ({
                          ...prev,
                          [primaryTargetKey]: applyBaseSelector(
                            prev[primaryTargetKey] ?? "",
                            sel.token,
                          ),
                        }))
                      }
                    />
                  ))}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {SELECTOR_MODIFIERS.map((mod) => (
                    <ActionChip
                      key={mod.suffix}
                      tone="neutral"
                      trailing="none"
                      label={isZh ? mod.labelZh : mod.labelEn}
                      onClick={() =>
                        setValues((prev) => ({
                          ...prev,
                          [primaryTargetKey]: applySelectorModifier(
                            prev[primaryTargetKey] ?? "@p",
                            mod.suffix,
                          ),
                        }))
                      }
                    />
                  ))}
                </div>
              </div>
            )}

            {visibleParams.length > 0 ? (
              <div className="grid gap-3.5 sm:grid-cols-2">
                {visibleParams.map((param) => {
                  const label = isZh ? param.labelZh : param.labelEn;
                  const placeholder = isZh
                    ? (param.placeholderZh ?? "")
                    : (param.placeholderEn ?? "");
                  const currentVal = values[param.key] ?? "";
                  return (
                    <Field key={param.key} label={label}>
                      {param.type === "select" && param.options ? (
                        <Select
                          label={label}
                          value={currentVal}
                          options={param.options.map((opt) => ({
                            value: opt.value,
                            label: isZh ? opt.labelZh : opt.labelEn,
                          }))}
                          onChange={(nextVal) =>
                            setValues((prev) => ({ ...prev, [param.key]: nextVal }))
                          }
                        />
                      ) : (
                        <TextInput
                          value={currentVal}
                          placeholder={placeholder}
                          onChange={(e) =>
                            setValues((prev) => ({ ...prev, [param.key]: e.target.value }))
                          }
                        />
                      )}
                    </Field>
                  );
                })}
              </div>
            ) : (
              <Notice tone="info">{t("lab.commands.noParamsHint")}</Notice>
            )}
          </section>

          {/* 实时生成结果与复制/保存预设 */}
          <section className="lumi-mat-card flex flex-col gap-3.5 rounded-panel p-5">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <SectionTitle title={t("lab.commands.outputTitle")} />
              <div className="flex flex-wrap items-center gap-3">
                <label className="flex items-center gap-2 text-fg-muted text-xs">
                  <span>{t("lab.commands.includeSlash")}</span>
                  <Switch
                    checked={includeSlash}
                    onChange={setIncludeSlash}
                    label={t("lab.commands.includeSlash")}
                  />
                </label>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setValues(defaultParamsOf(activeSpec))}
                >
                  <RotateCcw className="size-4" />
                  {t("lab.commands.resetBtn")}
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => void handleCopy(generated.command)}
                >
                  {copied ? <Check className="size-4" /> : <Copy className="size-4" />}
                  {copied ? t("lab.commands.copiedBtn") : t("lab.commands.copyBtn")}
                </Button>
              </div>
            </div>

            <pre className="lumi-mat-well select-all whitespace-pre-wrap break-all rounded-panel px-4 py-3 font-mono text-fg text-sm">
              {generated.command}
            </pre>

            {generated.warnings.map((warning) => (
              <Notice key={warning} tone="warning">
                {warning}
              </Notice>
            ))}

            <div className="flex flex-wrap items-center gap-2.5 pt-1">
              <TextInput
                value={presetName}
                onChange={(e) => setPresetName(e.target.value)}
                placeholder={t("lab.commands.presetNamePlaceholder")}
                className="min-w-[200px] flex-1"
              />
              <Button variant="ghost" size="sm" onClick={handleSavePreset}>
                <BookmarkPlus className="size-4" />
                {t("lab.commands.savePresetBtn")}
              </Button>
            </div>
          </section>

          {/* 本地已保存预设 */}
          <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
            <SectionTitle title={t("lab.commands.presetsTitle")} count={presets.length} />
            {presets.length === 0 ? (
              <p className="text-fg-muted text-xs">{t("lab.commands.presetsEmpty")}</p>
            ) : (
              <div className="flex flex-col gap-2">
                {presets.map((preset) => (
                  <div
                    key={preset.id}
                    className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-row px-3.5 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-medium text-fg text-sm">{preset.name}</span>
                        <Tag tone="neutral">{preset.version}</Tag>
                      </div>
                      <div className="mt-1 truncate font-mono text-fg-muted text-xs">
                        {preset.command}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Button variant="ghost" size="sm" onClick={() => handleApplyPreset(preset)}>
                        {t("lab.commands.loadPresetBtn")}
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        aria-label={t("lab.commands.copyBtn")}
                        onClick={() => void handleCopy(preset.command)}
                      >
                        <Copy className="size-4" />
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        aria-label={t("lab.commands.deletePresetBtn")}
                        onClick={() => handleDeletePreset(preset.id)}
                      >
                        <Trash2 className="size-4 text-danger" />
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
