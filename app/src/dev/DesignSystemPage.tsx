// 设计系统页（开发版专用，路由 #/dev/system；router.tsx 按 import.meta.env.DEV 挂上，正式包里没有这个文件）。
// 设计系统组件与令牌验收页：
// - 令牌：直接从样式表里读 [data-theme="light"] / [data-theme="dark"] 两块的变量，并排对照，两边缺哪个一眼看到；
// - 四层材质 × 两种主题，分别叠在截图上和底色上；
// - 交互原语的静止 / 悬停 / 按下 / 聚焦 / 选中 / 禁用（悬停、按下、聚焦三列由截图矩阵用调试协议强制显示）；
// - 图标全集：16 / 20 两档 + 选中，每个都能单独重播入场、停留、点击。
// 不套外壳（标题栏、侧栏、内容板），整页自己滚动，截图矩阵把视口拉到整页高度一次截全。
// 这里的文字只在本地开发时看，不走 i18n。
import {
  Check,
  ChevronDown,
  Download,
  FileDown,
  Folder,
  Heart,
  MoreHorizontal,
  Package,
  Plus,
  RefreshCw,
  Search,
  Settings,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Link } from "react-router";
import { LUMI_ICON_NAMES, LumiIcon, type LumiIconName } from "@/components/art/LumiIcon";
import { ActionChip } from "@/components/ui/ActionChip";
import { Button } from "@/components/ui/Button";
import { Checkbox } from "@/components/ui/Checkbox";
import { ChoiceCard } from "@/components/ui/ChoiceCard";
import { CtaButton } from "@/components/ui/CtaButton";
import { TextInput } from "@/components/ui/Field";
import { IconButton } from "@/components/ui/IconButton";
import { IconTile } from "@/components/ui/IconTile";
import { ListOption } from "@/components/ui/ListOption";
import { NavItem } from "@/components/ui/NavItem";
import { Notice } from "@/components/ui/Notice";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Swatch } from "@/components/ui/Swatch";
import { Switch } from "@/components/ui/Switch";
import { Tabs } from "@/components/ui/Tabs";
import { Tag } from "@/components/ui/Tag";
import { ToggleIconButton } from "@/components/ui/ToggleIconButton";
import type { GpuTier } from "@/lib/effects";
import { type IconPhase, replayIconMotion } from "@/lib/iconMotion/director";
import { ALL_MOTIONS } from "@/lib/iconMotion/presets";
import worldShot from "./fixtures/world-shot.jpg";

type Theme = "light" | "dark";
const THEMES: Theme[] = ["light", "dark"];
const THEME_NAME: Record<Theme, string> = { light: "浅色 · 白瓷", dark: "深色 · 黑曜石" };

// ---------- 令牌 ----------

interface TokenTable {
  /** 两种主题各自声明的变量和原始值 */
  values: Record<Theme, Map<string, string>>;
  /** :root 上的变量（主题块没写的就用它） */
  root: Map<string, string>;
  /** :root 上和主题无关的圆角 */
  radii: [string, string][];
}

/** 规则写给谁："both" 是组件层（`[data-theme]` 公共块，两种主题同一份） */
type Scope = Theme | "both" | "root" | null;

/** 看选择器列表里有没有整块的主题选择器（主色派生块还带着 `.accent-scope`，组件层是 `[data-theme]`） */
function scopeOf(selectorText: string): Scope {
  const selectors = selectorText.split(",").map((s) => s.trim());
  if (selectors.includes('[data-theme="light"]')) return "light";
  if (selectors.includes('[data-theme="dark"]')) return "dark";
  if (selectors.includes("[data-theme]")) return "both";
  if (selectors.includes(":root")) return "root";
  return null;
}

/**
 * 从页面里所有样式表读出 :root 和两块主题变量（vite 开发时样式是 <style> 标签，读得到）。
 * Tailwind 给 color-mix 写回退时会在块里嵌一个 @supports，嵌套规则后面的声明在 CSSOM 里变成
 * 「嵌套声明」子规则（CSSNestedDeclarations），所以要带着所在的块往下找。
 */
function readTokens(): TokenTable {
  const values: TokenTable["values"] = { light: new Map(), dark: new Map() };
  const root = new Map<string, string>();
  const take = (style: CSSStyleDeclaration, scope: Scope) => {
    if (!scope) return;
    for (const prop of style) {
      if (!prop.startsWith("--")) continue;
      const value = style.getPropertyValue(prop).trim();
      if (scope === "root") root.set(prop, value);
      else if (scope === "both") {
        values.light.set(prop, value);
        values.dark.set(prop, value);
      } else values[scope].set(prop, value);
    }
  };
  const visit = (rules: CSSRuleList, scope: Scope) => {
    for (const rule of rules) {
      if (rule instanceof CSSStyleRule) {
        const own = scopeOf(rule.selectorText);
        take(rule.style, own);
        if (rule.cssRules.length > 0) visit(rule.cssRules, own);
      } else if (rule instanceof CSSGroupingRule) {
        visit(rule.cssRules, scope);
      } else if ("style" in rule && rule.style instanceof CSSStyleDeclaration) {
        take(rule.style, scope);
      }
    }
  };
  for (const sheet of document.styleSheets) {
    try {
      visit(sheet.cssRules, null);
    } catch {
      // 跨域样式表读不了，跳过
    }
  }
  const radii = [...root].filter(([name]) => name.startsWith("--r-"));
  return { values, root, radii };
}

const GROUPS: [string, RegExp][] = [
  ["表面", /^--(bg|surface|overlay|placeholder|control|scrim)/],
  ["材质", /^--mat-/],
  ["文字", /^--(fg|on-)/],
  ["边线与高光", /^--(line|specular|edge|hairline)/],
  ["主色", /^--(accent|glow)/],
  ["状态", /^--(danger|warning|success)/],
  ["首页与氛围", /^--(hero|sky|mote|backdrop|night|day|veil)/],
  ["阴影", /^--(shadow|focus-ring)/],
  ["组件层（选中、移到、导航）", /^--(sel|hover|nav)-/],
  ["插画与导出", /^--(art|scene|share|report)-/],
];

function groupOf(name: string): string {
  return GROUPS.find(([, pattern]) => pattern.test(name))?.[0] ?? "其他";
}

type Kind = "color" | "shadow" | "image" | "text";

/** 在某个主题的容器里试一下这个变量能当什么用 */
function kindOf(probe: HTMLElement, name: string): Kind {
  const style = probe.style;
  style.cssText = `background-color: var(${name})`;
  if (getComputedStyle(probe).backgroundColor !== "rgba(0, 0, 0, 0)") return "color";
  style.cssText = `box-shadow: var(${name})`;
  if (getComputedStyle(probe).boxShadow !== "none") return "shadow";
  style.cssText = `background-image: var(${name})`;
  if (getComputedStyle(probe).backgroundImage !== "none") return "image";
  return "text";
}

function TokenCell({
  theme,
  name,
  value,
  fallback,
  kind,
}: {
  theme: Theme;
  name: string;
  value?: string;
  /** 主题块没写时用的 :root 值 */
  fallback?: string;
  kind: Kind;
}) {
  if (value === undefined && fallback === undefined) {
    return (
      <td data-theme={theme} className="bg-bg px-3 py-2 text-danger text-xs">
        这一边没有
      </td>
    );
  }
  const sample =
    kind === "color" ? (
      <span
        className="inline-block h-6 w-12 shrink-0 rounded-badge border border-line"
        style={{ backgroundColor: `var(${name})` }}
      />
    ) : kind === "shadow" ? (
      <span
        className="inline-block h-6 w-12 shrink-0 rounded-badge bg-surface"
        style={{ boxShadow: `var(${name})` }}
      />
    ) : kind === "image" ? (
      <span
        className="inline-block h-6 w-12 shrink-0 rounded-badge border border-line"
        style={{ backgroundImage: `var(${name})` }}
      />
    ) : null;
  return (
    <td data-theme={theme} className="bg-bg px-3 py-2 align-top text-fg">
      <div className="flex items-start gap-3">
        {sample}
        <code className="break-all font-mono text-2xs text-fg-muted">
          {value ?? fallback}
          {value === undefined && <span className="text-warning">（沿用 :root）</span>}
        </code>
      </div>
    </td>
  );
}

function TokenSection() {
  const [table, setTable] = useState<TokenTable | null>(null);
  const [kinds, setKinds] = useState<Map<string, Kind>>(new Map());
  const probes = useRef<Record<Theme, HTMLDivElement | null>>({ light: null, dark: null });

  useLayoutEffect(() => {
    const read = readTokens();
    const found = new Map<string, Kind>();
    for (const theme of THEMES) {
      const probe = probes.current[theme];
      if (!probe) continue;
      for (const name of [...read.values.light.keys(), ...read.values.dark.keys()]) {
        if (!found.has(name)) found.set(name, kindOf(probe, name));
      }
    }
    setKinds(found);
    setTable(read);
  }, []);

  const names = table
    ? [...new Set([...table.values.light.keys(), ...table.values.dark.keys()])].sort()
    : [];
  const onlyLight = names.filter((n) => table && !table.values.dark.has(n));
  const onlyDark = names.filter((n) => table && !table.values.light.has(n));
  const groups = new Map<string, string[]>();
  for (const name of names) {
    const group = groupOf(name);
    groups.set(group, [...(groups.get(group) ?? []), name]);
  }
  const order = [...GROUPS.map(([g]) => g), "其他"];

  return (
    <Section
      id="tokens"
      title="令牌"
      note="直接读样式表里两块主题变量，左右并排；某一块没写的沿用 :root 的值（橙字标出）。两块的变量集必须完全一致（styles/tokens.test.ts 守住）。"
    >
      {/* 判断变量类型用的探针：各自挂在对应主题下 */}
      {THEMES.map((theme) => (
        <div
          key={theme}
          data-theme={theme}
          aria-hidden
          className="pointer-events-none absolute size-0 overflow-hidden opacity-0"
        >
          <div
            ref={(el) => {
              probes.current[theme] = el;
            }}
          />
        </div>
      ))}
      {table && (
        <p className="text-sm">
          浅色块 {table.values.light.size} 个、深色块 {table.values.dark.size} 个变量。
          {onlyLight.length + onlyDark.length === 0 ? (
            <span className="text-fg-muted"> 两边一致。</span>
          ) : (
            <span className="text-danger">
              {onlyLight.length > 0 && ` 只在浅色块里写了：${onlyLight.join("、")}。`}
              {onlyDark.length > 0 && ` 只在深色块里写了：${onlyDark.join("、")}。`}
            </span>
          )}
        </p>
      )}
      {order
        .filter((group) => groups.has(group))
        .map((group) => (
          <div key={group} className="overflow-hidden rounded-panel border border-line">
            <table className="w-full table-fixed border-collapse text-left">
              <thead>
                <tr className="bg-surface-2 text-fg-muted text-xs">
                  <th className="w-56 px-3 py-2 font-medium">{group}</th>
                  <th className="px-3 py-2 font-medium">{THEME_NAME.light}</th>
                  <th className="px-3 py-2 font-medium">{THEME_NAME.dark}</th>
                </tr>
              </thead>
              <tbody>
                {(groups.get(group) ?? []).map((name) => (
                  <tr key={name} className="border-line border-t">
                    <td className="px-3 py-2 align-top font-mono text-xs">{name}</td>
                    {THEMES.map((theme) => (
                      <TokenCell
                        key={theme}
                        theme={theme}
                        name={name}
                        value={table?.values[theme].get(name)}
                        fallback={table?.root.get(name)}
                        kind={kinds.get(name) ?? "text"}
                      />
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ))}
      {table && table.radii.length > 0 && (
        <div className="flex flex-wrap gap-4">
          {table.radii.map(([name, value]) => (
            <div key={name} className="flex w-36 flex-col items-center gap-2">
              <div
                className="h-16 w-full border-2 border-accent bg-accent-soft"
                style={{ borderRadius: `var(${name})` }}
              />
              <code className="font-mono text-2xs text-fg-muted">
                {name}: {value}
              </code>
            </div>
          ))}
        </div>
      )}
    </Section>
  );
}

// ---------- 材质 ----------

function MaterialStage({ theme, onPhoto }: { theme: Theme; onPhoto: boolean }) {
  return (
    <div
      data-theme={theme}
      className="relative overflow-hidden rounded-dialog bg-bg p-5 text-fg"
      style={
        onPhoto
          ? {
              backgroundImage: `url(${worldShot})`,
              backgroundSize: "cover",
              backgroundPosition: "center",
            }
          : undefined
      }
    >
      <div className="mb-4 flex items-center gap-2">
        <span className="inline-flex h-8 items-center gap-2 rounded-pill lumi-mat-float px-3 text-sm">
          <span className="size-1.5 rounded-pill bg-accent" />
          lumi-mat-float 浮层
        </span>
        <span className="text-on-hero text-xs">{onPhoto ? "叠在截图上" : "叠在底色上"}</span>
      </div>
      <div className="flex flex-col gap-3 rounded-dialog lumi-mat-panel p-4">
        <p className="font-medium text-sm">lumi-mat-panel 面板</p>
        <div className="flex flex-col gap-3 rounded-panel lumi-mat-card p-3">
          <p className="text-sm">lumi-mat-card 卡片</p>
          <p className="text-fg-muted text-xs">卡片里的说明文字，看层次和对比度。</p>
          <div className="flex h-9 items-center gap-2 rounded-pill lumi-mat-well px-3 text-fg-muted text-sm">
            <Search className="size-4" aria-hidden />
            lumi-mat-well 凹槽
          </div>
        </div>
        <div className="grid grid-cols-2 gap-3">
          <div className="rounded-panel lumi-mat-card p-3 text-xs">并排的卡片</div>
          <div className="rounded-panel lumi-mat-card p-3 text-xs">并排的卡片</div>
        </div>
      </div>
      <div className="absolute right-5 bottom-5 flex w-40 flex-col gap-1 rounded-panel lumi-mat-float p-1.5 text-sm">
        <span className="rounded-row px-2.5 py-1.5">菜单项</span>
        <span className="rounded-row bg-surface-hover px-2.5 py-1.5">移到的菜单项</span>
        <span className="rounded-row px-2.5 py-1.5 text-danger">危险菜单项</span>
      </div>
    </div>
  );
}

function MaterialSection() {
  return (
    <Section
      id="materials"
      title="四层材质 × 两种主题"
      note="同一套四层：浮层、面板、卡片、凹槽。模糊档位跟着根元素的 data-gpu-tier 走，切档位看差别。"
    >
      <div className="grid grid-cols-2 gap-4">
        {THEMES.map((theme) => (
          <MaterialStage key={`${theme}-photo`} theme={theme} onPhoto />
        ))}
        {THEMES.map((theme) => (
          <MaterialStage key={`${theme}-solid`} theme={theme} onPhoto={false} />
        ))}
      </div>
    </Section>
  );
}

// ---------- 交互态 ----------

const STATES = ["rest", "hover", "active", "focus", "selected", "disabled"] as const;
type State = (typeof STATES)[number];
const STATE_NAME: Record<State, string> = {
  rest: "静止",
  hover: "悬停",
  active: "按下",
  focus: "键盘聚焦",
  selected: "选中",
  disabled: "禁用",
};
/** 这几列要截图矩阵用调试协议强制伪类 */
const FORCED: Partial<Record<State, string>> = {
  hover: "hover",
  active: "hover,active",
  focus: "focus,focus-visible",
};

interface StateRow {
  name: string;
  /** 返回 null 表示这个原语没有这种状态 */
  render: (state: State) => ReactNode | null;
  /** 强制伪类加在哪个元素上（默认是格子里的第一个元素） */
  target?: { selector: string; index?: number };
}

const noop = () => undefined;
const TAB_OPTIONS = [
  { value: "a", label: "内容" },
  { value: "b", label: "世界" },
  { value: "c", label: "截图" },
];
const SEGMENT_OPTIONS = [
  { value: "a", label: "模组" },
  { value: "b", label: "光影包" },
  { value: "c", label: "资源包" },
];

const ROWS: StateRow[] = [
  ...(["primary", "secondary", "outline", "ghost", "danger"] as const).map(
    (variant): StateRow => ({
      name: `Button ${variant}`,
      render: (state) =>
        state === "selected" ? null : (
          <Button variant={variant} disabled={state === "disabled"}>
            <Download className="size-4" aria-hidden />
            安装
          </Button>
        ),
    }),
  ),
  ...(["ghost", "secondary", "card", "primary"] as const).map(
    (variant): StateRow => ({
      name: `IconButton ${variant}`,
      render: (state) => (
        <IconButton
          label="设置"
          variant={variant}
          tooltip={false}
          pressed={state === "selected"}
          disabled={state === "disabled"}
        >
          <LumiIcon name="settings" size={16} />
        </IconButton>
      ),
    }),
  ),
  ...(["accent", "neutral"] as const).map(
    (variant): StateRow => ({
      name: `CtaButton ${variant}`,
      render: (state) =>
        state === "selected" ? null : (
          <CtaButton
            size="md"
            variant={variant}
            label="开始游戏"
            icon={<LumiIcon name="play" size={16} />}
            disabled={state === "disabled"}
            onClick={noop}
          />
        ),
    }),
  ),
  ...(["accent", "neutral"] as const).map(
    (tone): StateRow => ({
      name: `ActionChip ${tone}`,
      render: (state) => (
        <ActionChip
          label="Fabric"
          tone={tone}
          selected={state === "selected"}
          disabled={state === "disabled"}
          onClick={noop}
        />
      ),
    }),
  ),
  {
    name: "ActionChip 导航",
    render: (state) =>
      state === "selected" ? null : (
        <ActionChip label="下一步：去下界" disabled={state === "disabled"} onClick={noop} />
      ),
  },
  {
    name: "ChoiceCard",
    render: (state) => (
      <ChoiceCard
        selected={state === "selected"}
        disabled={state === "disabled"}
        className="flex w-40 flex-col gap-0.5 py-2.5 pr-8 pl-3"
      >
        <span className="font-medium text-sm">合并</span>
        <span className="text-fg-muted text-xs">两边的都留着</span>
      </ChoiceCard>
    ),
  },
  {
    name: "ListOption",
    render: (state) => (
      <div className="w-40">
        <ListOption
          role="button"
          selected={state === "selected"}
          disabled={state === "disabled"}
          className="px-2.5 py-2 text-sm"
        >
          <Folder className="size-4 shrink-0" aria-hidden />
          <span className="min-w-0 flex-1 truncate">生存</span>
        </ListOption>
      </div>
    ),
  },
  {
    name: "NavItem",
    render: (state) => (
      <div className="w-40">
        <NavItem
          active={state === "selected"}
          beamId={`system-${state}`}
          disabled={state === "disabled"}
          icon={<Settings className="size-4" aria-hidden />}
        >
          外观
        </NavItem>
      </div>
    ),
  },
  {
    name: "ToggleIconButton",
    render: (state) => (
      <ToggleIconButton
        label="外层"
        on={state === "selected"}
        disabled={state === "disabled"}
        onChange={noop}
      >
        <Heart className="size-4" aria-hidden />
      </ToggleIconButton>
    ),
  },
  {
    name: "Swatch",
    render: (state) => (
      <Swatch
        label="主色"
        selected={state === "selected"}
        disabled={state === "disabled"}
        check
        className="bg-accent text-on-accent"
        style={{}}
      />
    ),
  },
  {
    name: "Tabs（第二项）",
    target: { selector: '[role="tab"]', index: 1 },
    render: (state) =>
      state === "selected" || state === "disabled" ? null : (
        <Tabs label="页签" size="sm" value="a" options={TAB_OPTIONS} onChange={noop} />
      ),
  },
  {
    name: "Segmented（第二项）",
    target: { selector: "button", index: 1 },
    render: (state) =>
      state === "selected" || state === "disabled" ? null : (
        <Segmented label="分段" size="sm" value="a" options={SEGMENT_OPTIONS} onChange={noop} />
      ),
  },
  {
    name: "Switch",
    render: (state) => (
      <Switch
        label="开关"
        checked={state === "selected"}
        disabled={state === "disabled"}
        onChange={noop}
      />
    ),
  },
  {
    name: "Checkbox",
    render: (state) => (
      <Checkbox
        label="勾选"
        checked={state === "selected"}
        disabled={state === "disabled"}
        onChange={noop}
      />
    ),
  },
  {
    name: "Select",
    target: { selector: "button" },
    render: (state) =>
      state === "selected" ? null : (
        <Select
          label="下拉"
          value="auto"
          options={[{ value: "auto", label: "自动" }]}
          disabled={state === "disabled"}
          onChange={noop}
          className="w-32"
        />
      ),
  },
  {
    name: "TextInput",
    target: { selector: "input" },
    render: (state) =>
      state === "selected" ? null : (
        <TextInput
          aria-label="输入框"
          placeholder="搜索实例"
          disabled={state === "disabled"}
          className="w-36"
        />
      ),
  },
  {
    name: "Tag（只有静止）",
    render: (state) =>
      state === "rest" ? (
        <div className="flex flex-wrap gap-1">
          {(["neutral", "accent", "success", "warning", "danger"] as const).map((tone) => (
            <Tag key={tone} tone={tone}>
              {tone}
            </Tag>
          ))}
        </div>
      ) : null,
  },
];

function StateCell({ row, state }: { row: StateRow; state: State }) {
  const content = row.render(state);
  if (content === null) return <td className="px-3 py-3 text-center text-fg-muted text-xs">—</td>;
  return (
    <td className="px-3 py-3">
      <div
        data-force-state={FORCED[state]}
        data-force-target={row.target?.selector}
        data-force-index={row.target?.index}
        className="flex items-center"
      >
        {content}
      </div>
    </td>
  );
}

function StateSection() {
  const root = useRef<HTMLDivElement>(null);
  // 给要强制伪类的元素打标记（截图矩阵按 data-force-node 找节点）；每次渲染后重新标，元素换了也跟得上
  useEffect(() => {
    for (const cell of root.current?.querySelectorAll<HTMLElement>("[data-force-state]") ?? []) {
      const { forceState, forceTarget, forceIndex } = cell.dataset;
      const target = forceTarget
        ? cell.querySelectorAll<HTMLElement>(forceTarget)[Number(forceIndex ?? 0)]
        : (cell.firstElementChild as HTMLElement | null);
      if (target && forceState) target.dataset.forceNode = forceState;
    }
  });
  return (
    <Section
      id="states"
      title="交互态"
      note="悬停、按下、键盘聚焦三列由截图矩阵用调试协议强制显示；直接看这一页时，这三列和静止一样，把鼠标移上去看。"
    >
      <div ref={root} className="flex flex-col gap-4">
        {THEMES.map((theme) => (
          <div
            key={theme}
            data-theme={theme}
            className="overflow-x-auto rounded-dialog border border-line bg-bg p-2 text-fg"
          >
            <p className="px-3 pt-2 font-medium text-sm">{THEME_NAME[theme]}</p>
            <table className="border-collapse text-left">
              <thead>
                <tr className="text-fg-muted text-xs">
                  <th className="px-3 py-2 font-medium">原语</th>
                  {STATES.map((state) => (
                    <th key={state} className="px-3 py-2 font-medium whitespace-nowrap">
                      {STATE_NAME[state]}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {ROWS.map((row) => (
                  <tr key={row.name} className="border-line-subtle border-t">
                    <td className="px-3 py-3 font-mono text-2xs text-fg-muted whitespace-nowrap">
                      {row.name}
                    </td>
                    {STATES.map((state) => (
                      <StateCell key={state} row={row} state={state} />
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ))}
      </div>
    </Section>
  );
}

// ---------- 图标 ----------

const PHASES: [IconPhase, string][] = [
  ["enter", "入场"],
  ["idle", "停留"],
  ["activate", "点击"],
];

const LUCIDE_SAMPLES = [
  X,
  Plus,
  Search,
  Download,
  Settings,
  Trash2,
  Heart,
  Check,
  ChevronDown,
  MoreHorizontal,
  Folder,
  RefreshCw,
];

/** 放在真实位置上看：侧栏、标题栏、菜单各放哪些 */
const CONTEXT_RAIL: LumiIconName[] = ["home", "library", "discover", "lab", "link", "add"];
const CONTEXT_TITLEBAR: LumiIconName[] = [
  "search",
  "download",
  "sun",
  "moon",
  "palette",
  "settings",
];
const CONTEXT_MENU: LumiIconName[] = ["skin", "screenshot", "log", "notes", "world", "play"];
/** 设置左栏（全局 7 栏 + 实例设置的「通用」） */
const CONTEXT_SETTINGS: LumiIconName[] = [
  "palette",
  "translate",
  "game",
  "sync",
  "coffee",
  "storage",
  "download",
  "link",
  "about",
  "general",
];
const CONTEXT_SETTINGS_LABEL: Partial<Record<LumiIconName, string>> = {
  palette: "外观",
  coffee: "Java",
  download: "内容与下载",
};

const ICON_LABEL: Record<LumiIconName, string> = {
  home: "首页",
  library: "实例库",
  lab: "实验室",
  link: "联机",
  discover: "发现",
  add: "新建",
  settings: "设置",
  download: "下载",
  search: "搜索",
  sun: "太阳",
  moon: "月亮",
  palette: "调色盘",
  play: "开始游戏",
  coffee: "咖啡",
  skin: "皮肤",
  screenshot: "截图",
  log: "日志",
  notes: "笔记",
  world: "世界",
  game: "游戏",
  sync: "实例同步",
  storage: "存储与备份",
  about: "关于",
  general: "通用",
  translate: "语言与翻译",
};

/** 侧栏那种 40px 融景按钮（和 Rail 同一套类），选中时浅底 + 主色微光点 */
function RailSample({ children, active = false }: { children: ReactNode; active?: boolean }) {
  return (
    <button
      type="button"
      aria-label="侧栏按钮样张"
      className={`lumi-nav-link lumi-melted-icon lumi-press relative grid size-10 place-items-center rounded-pill ${
        active ? "is-active text-sel-fg" : "text-fg-muted hover:text-fg"
      }`}
    >
      {children}
    </button>
  );
}

function IconRow({ name }: { name: LumiIconName }) {
  const row = useRef<HTMLTableRowElement>(null);
  const replay = (phase: IconPhase) => {
    for (const svg of row.current?.querySelectorAll<SVGElement>(`svg.lumi-kinetic-${name}`) ?? []) {
      replayIconMotion(svg, phase);
    }
  };
  return (
    <tr ref={row} className="border-line-subtle border-t">
      <td className="px-3 py-2 text-xs">
        <span className="font-mono">{name}</span>
        <span className="ml-1.5 text-fg-muted">{ICON_LABEL[name]}</span>
      </td>
      <td className="px-3 py-2">
        <RailSample>
          <LumiIcon name={name} size={20} />
        </RailSample>
      </td>
      <td className="px-3 py-2">
        <RailSample active>
          <LumiIcon name={name} size={20} active />
        </RailSample>
      </td>
      <td className="px-3 py-2">
        <button
          type="button"
          aria-label={`${name} 16`}
          className="lumi-btn-ghost lumi-press grid size-8 place-items-center rounded-pill"
        >
          <LumiIcon name={name} size={16} />
        </button>
      </td>
      <td className="px-3 py-2">
        <div className="flex gap-1.5" data-icon-still>
          {PHASES.map(([phase, label]) => (
            <Button key={phase} size="sm" variant="ghost" onClick={() => replay(phase)}>
              {label}
            </Button>
          ))}
        </div>
      </td>
    </tr>
  );
}

function IconSection() {
  return (
    <Section
      id="icons"
      title="图标"
      note="自绘图标 24 个：Minecraft 拟物，能自然放的地方放一颗微光点，20 / 16 两种网格各画一版，线宽由 --lumi-stroke-20 / --lumi-stroke-16 换算成整数个物理像素。鼠标移上去播入场和停留，点一下播点击；下面放在真实位置上看，再把入场动作按时间摆成 8 帧。"
    >
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {THEMES.map((theme) => (
          <div
            key={theme}
            data-theme={theme}
            data-capture={`icons-${theme}`}
            className="rounded-dialog border border-line bg-bg p-2 text-fg"
          >
            <p className="px-3 pt-2 font-medium text-sm">{THEME_NAME[theme]}</p>
            <table className="border-collapse text-left">
              <thead>
                <tr className="text-fg-muted text-xs">
                  <th className="px-3 py-2 font-medium">名字</th>
                  <th className="px-3 py-2 font-medium">20</th>
                  <th className="px-3 py-2 font-medium">20 · 选中</th>
                  <th className="px-3 py-2 font-medium">16</th>
                  <th className="px-3 py-2 font-medium">重播</th>
                </tr>
              </thead>
              <tbody>
                {LUMI_ICON_NAMES.map((name) => (
                  <IconRow key={name} name={name} />
                ))}
              </tbody>
            </table>
            {/* 放在真实位置上看：侧栏一列（40px 按钮 + 20 网格）、标题栏一排（32px 按钮 + 20 网格）、菜单几行（16 网格 + 字） */}
            <div
              data-capture="icons-context"
              className="mt-2 flex items-start gap-6 border-line-subtle border-t px-3 py-3"
            >
              <div className="flex flex-col gap-3.5">
                {CONTEXT_RAIL.map((name, index) => (
                  <RailSample key={name} active={index === 0}>
                    <LumiIcon name={name} size={20} active={index === 0} />
                  </RailSample>
                ))}
              </div>
              <div className="flex min-w-0 flex-1 flex-col gap-3">
                <div className="flex items-center gap-1">
                  {CONTEXT_TITLEBAR.map((name) => (
                    <button
                      key={name}
                      type="button"
                      aria-label={ICON_LABEL[name]}
                      className="lumi-btn-ghost lumi-press grid size-8 place-items-center rounded-pill text-fg-muted hover:text-fg"
                    >
                      <LumiIcon name={name} size={20} />
                    </button>
                  ))}
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="flex flex-col gap-0.5">
                    <p className="px-3 pb-1 text-2xs text-fg-muted">设置左栏</p>
                    {CONTEXT_SETTINGS.map((name, index) => (
                      <div
                        key={name}
                        className={`flex h-9 items-center gap-3 rounded-panel-inner px-3 text-sm ${
                          index === 3 ? "bg-sel text-sel-fg" : "hover:bg-hover"
                        }`}
                      >
                        <LumiIcon name={name} size={16} active={index === 3} />
                        {CONTEXT_SETTINGS_LABEL[name] ?? ICON_LABEL[name]}
                      </div>
                    ))}
                  </div>
                  <div className="flex flex-col gap-0.5">
                    <p className="px-3 pb-1 text-2xs text-fg-muted">菜单</p>
                    {CONTEXT_MENU.map((name) => (
                      <div
                        key={name}
                        className="flex h-9 items-center gap-3 rounded-panel-inner px-3 text-sm hover:bg-hover"
                      >
                        <LumiIcon name={name} size={16} />
                        {ICON_LABEL[name]}
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            </div>
            {/* 入场动作按时间摆成 8 帧静止画面（截图看得到动作）；整体弹跳不进分帧，只看部件 */}
            <div
              data-capture="icons-film"
              className="flex flex-col gap-2 border-line-subtle border-t px-3 py-3"
            >
              <p className="text-fg-muted text-xs">入场动作分帧（每帧间隔按动作总长平分）</p>
              {LUMI_ICON_NAMES.map((name) => (
                <MotionFilmstrip key={name} name={name} />
              ))}
            </div>
          </div>
        ))}
      </div>
      <div className="rounded-panel border border-line p-4">
        <p className="mb-3 text-fg-muted text-xs">
          lucide 图标统一成不随尺寸缩放的线宽（vector-effect: non-scaling-stroke）：16px 及以下跟 16
          网格（{"--lumi-stroke-16"}），20px 及以上跟 20 网格（{"--lumi-stroke-20"}）。
        </p>
        {(["size-4", "size-5", "size-6"] as const).map((size) => (
          <div key={size} className="flex items-center gap-4 py-1.5">
            <code className="w-16 font-mono text-2xs text-fg-muted">{size}</code>
            {LUCIDE_SAMPLES.map((Icon) => (
              <Icon key={Icon.displayName ?? Icon.name} className={size} aria-hidden />
            ))}
          </div>
        ))}
      </div>
    </Section>
  );
}

const FILMSTRIP_FRAMES = 8;

/** 一个图标的入场动作摆成几帧：每帧一份图标，部件的动画暂停在对应时刻 */
function MotionFilmstrip({ name }: { name: LumiIconName }) {
  const strip = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const motion = ALL_MOTIONS[name];
    if (!motion || motion === "none" || !strip.current) return;
    const clips = Object.entries(motion.parts).flatMap(([selector, part]) =>
      part.enter ? [{ selector, clip: part.enter }] : [],
    );
    const total = Math.max(...clips.map(({ clip }) => (clip.delay ?? 0) + clip.duration));
    const started: Animation[] = [];
    strip.current.querySelectorAll<SVGElement>("svg").forEach((svg, index) => {
      const at = (total * index) / (FILMSTRIP_FRAMES - 1);
      for (const { selector, clip } of clips) {
        const targets = selector === ":scope" ? [svg] : [...svg.querySelectorAll(selector)];
        for (const target of targets) {
          if (target !== svg && target instanceof SVGElement) {
            target.style.transformBox = "fill-box";
            target.style.transformOrigin = motion.origins?.[selector] ?? "50% 50%";
          }
          const animation = target.animate(clip.keyframes, {
            duration: clip.duration,
            delay: clip.delay ?? 0,
            composite: clip.composite ?? "add",
            fill: "both",
          });
          animation.pause();
          animation.currentTime = at;
          started.push(animation);
        }
      }
    });
    return () => {
      for (const animation of started) animation.cancel();
    };
  }, [name]);
  return (
    <div ref={strip} className="flex items-center gap-2" data-icon-still>
      <span className="w-14 shrink-0 font-mono text-2xs text-fg-muted">{name}</span>
      {Array.from({ length: FILMSTRIP_FRAMES }, (_, index) => (
        <span
          key={index}
          className="grid size-10 place-items-center rounded-row border border-line-subtle"
        >
          <LumiIcon name={name} size={20} />
        </span>
      ))}
    </div>
  );
}

// ---------- 页面 ----------

/** 提示框四种语气与主色图标方块三档尺寸（深浅主题并排预览） */
function NoticeSection() {
  return (
    <Section
      id="notices"
      title="提示框 · 图标方块"
      note="ui/Notice 四种语气（信息 / 好消息 / 注意 / 出错），字一律正文颜色，语气只看底、边和图标；ui/IconTile 32 / 40 / 48 装 16 / 20 / 24 的图标。"
    >
      <div className="grid grid-cols-2 gap-4" data-capture="notices">
        {THEMES.map((theme) => (
          <div
            key={theme}
            data-theme={theme}
            className="flex flex-col gap-3 rounded-panel bg-bg p-5 text-fg"
          >
            <Notice tone="info">整合包会先备份当前实例，更新失败可以一键回到原来的版本。</Notice>
            <Notice
              tone="success"
              title="最近一次能玩的快照"
              action={
                <Button size="sm" variant="primary">
                  回到这里
                </Button>
              }
            >
              改动之后还没进过游戏，确认能玩再继续。
            </Notice>
            <Notice tone="warning" footer={<Button size="sm">打开官方帮助</Button>}>
              这个账户没有 Java 版的游玩权，购买后重新登录即可。
            </Notice>
            <Notice tone="danger">降级可能损坏存档，建议先备份世界。</Notice>
            <div className="flex items-center gap-3">
              <IconTile icon={Upload} size={32} />
              <IconTile icon={Package} />
              <IconTile icon={FileDown} size={48} />
            </div>
          </div>
        ))}
      </div>
    </Section>
  );
}

function Section({
  id,
  title,
  note,
  children,
}: {
  id: string;
  title: string;
  note?: string;
  children: ReactNode;
}) {
  return (
    <section id={id} className="relative flex flex-col gap-4">
      <div>
        <h2 className="font-semibold text-xl">{title}</h2>
        {note && <p className="text-fg-muted text-sm">{note}</p>}
      </div>
      {children}
    </section>
  );
}

function useRootState() {
  const read = () => {
    const root = document.documentElement;
    const style = getComputedStyle(root);
    return {
      theme: (root.dataset.theme === "dark" ? "dark" : "light") as Theme,
      tier: (root.dataset.gpuTier ?? "high") as GpuTier,
      dpr: window.devicePixelRatio,
      stroke20: style.getPropertyValue("--lumi-stroke-20").trim(),
      stroke16: style.getPropertyValue("--lumi-stroke-16").trim(),
    };
  };
  const [state, setState] = useState(read);
  useEffect(() => {
    const update = () => setState(read());
    const observer = new MutationObserver(update);
    observer.observe(document.documentElement, {
      attributeFilter: ["data-theme", "data-gpu-tier", "style"],
    });
    const media = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    media.addEventListener("change", update);
    return () => {
      observer.disconnect();
      media.removeEventListener("change", update);
    };
  }, []);
  return state;
}

export function DesignSystemPage() {
  const state = useRootState();
  const visual = window.__lumiVisual;
  return (
    <div data-capture-root className="h-dvh overflow-y-auto bg-bg text-fg">
      <div className="mx-auto flex max-w-[1440px] flex-col gap-12 px-8 py-8 pb-24">
        <header className="flex flex-col gap-3">
          <div className="flex items-center justify-between gap-4">
            <h1 className="font-semibold text-2xl">设计系统</h1>
            <Link to="/dev/components" className="text-accent-text text-sm">
              组件展示页
            </Link>
          </div>
          <p className="text-fg-muted text-sm">
            开发版专用，Lumi 3.4 重建的验收台。主题、档位只改内存里的状态，不写设置；截图矩阵（pnpm
            visual）会把这一页整页截下来。
          </p>
          <div className="flex flex-wrap items-center gap-4">
            {visual && (
              <>
                <Segmented<Theme>
                  label="主题"
                  size="sm"
                  value={state.theme}
                  options={[
                    { value: "light", label: "浅色" },
                    { value: "dark", label: "深色" },
                  ]}
                  onChange={(theme) => void visual.setTheme(theme)}
                />
                <Segmented<GpuTier>
                  label="档位"
                  size="sm"
                  value={state.tier}
                  options={[
                    { value: "high", label: "high" },
                    { value: "balanced", label: "balanced" },
                    { value: "lite", label: "lite" },
                  ]}
                  onChange={(tier) => void visual.setTier(tier)}
                />
              </>
            )}
            <code className="font-mono text-fg-muted text-xs">
              主题 {state.theme} · 档位 {state.tier} · 像素比 {state.dpr} · 线宽 20 网格{" "}
              {state.stroke20}、16 网格 {state.stroke16}
            </code>
          </div>
        </header>
        <TokenSection />
        <MaterialSection />
        <StateSection />
        <IconSection />
        <NoticeSection />
      </div>
    </div>
  );
}
