import type { LucideIcon } from "lucide-react";
import { LayoutGroup, m } from "motion/react";
import { type KeyboardEvent, useId, useRef } from "react";
import { spring } from "@/lib/motion";
import { playLumiSound } from "@/lib/sound";
import { LumiIcon, type LumiIconName } from "../art/LumiIcon";

export interface TabOption<T extends string> {
  value: T;
  label: string;
  /** lucide 图标，或自绘图标的名字（实例页签的世界、截图、日志、笔记） */
  icon?: LucideIcon | LumiIconName;
  count?: number;
}

/**
 * 一级页签组件：底部主色滑动指示条与柔和上浮光晕。
 * 底部 2.5px 主色 layoutId 光轨 + 8px 向上淡泛光，释放纵深并与 L2 Segmented 筛选彻底分权。
 * 键盘：左右方向键切换。
 */
export function Tabs<T extends string>({
  value,
  options,
  onChange,
  label,
  size = "md",
}: {
  value: T;
  options: TabOption<T>[];
  onChange: (value: T) => void;
  label: string;
  /** `sm`：卡片、浮层里的小页签（首页资讯面板），字 12 号、高 28 */
  size?: "md" | "sm";
}) {
  const small = size === "sm";
  const id = useId();
  const listRef = useRef<HTMLDivElement>(null);

  const onKeyDown = (event: KeyboardEvent) => {
    let nextIndex = -1;
    const index = options.findIndex((o) => o.value === value);
    if (event.key === "ArrowRight") nextIndex = (index + 1 + options.length) % options.length;
    else if (event.key === "ArrowLeft") nextIndex = (index - 1 + options.length) % options.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = options.length - 1;
    else return;
    event.preventDefault();
    const next = options[nextIndex];
    if (!next) return;
    playLumiSound("tab");
    onChange(next.value);
    listRef.current?.querySelector<HTMLButtonElement>(`[data-tab="${next.value}"]`)?.focus();
  };

  return (
    <LayoutGroup inherit={false}>
      <div
        ref={listRef}
        role="tablist"
        aria-label={label}
        onKeyDown={onKeyDown}
        className="flex shrink-0 items-center gap-1 overflow-x-auto whitespace-nowrap"
      >
        {options.map(({ value: v, label: text, icon: Icon, count }) => {
          const active = v === value;
          return (
            <button
              key={v}
              type="button"
              role="tab"
              data-tab={v}
              aria-selected={active}
              tabIndex={active ? 0 : -1}
              onClick={() => {
                if (!active) playLumiSound("tab");
                onChange(v);
              }}
              className={`group/tab lumi-press relative inline-flex items-center rounded-row transition-[background-color,color,scale] duration-(--motion-press) ${
                small ? "h-7 gap-1.5 px-1.5 text-xs" : "h-10 gap-2 px-3.5 text-sm"
              } ${active ? "font-medium text-sel-fg" : "text-fg-muted hover:bg-hover hover:text-fg"}`}
            >
              {typeof Icon === "string" ? (
                <LumiIcon name={Icon} active={active} className="relative" />
              ) : (
                Icon && <Icon className="relative size-4 shrink-0" aria-hidden />
              )}
              <span className="relative">{text}</span>
              {count !== undefined && (
                <span
                  className={`lumi-num relative rounded-badge px-1.5 py-0.5 text-2xs leading-none ${
                    active ? "bg-sel text-sel-fg" : "lumi-mat-well text-fg-muted"
                  }`}
                >
                  {count}
                </span>
              )}
              {active && (
                <m.span
                  layoutId={`tabs-${id}`}
                  layoutDependency={value}
                  aria-hidden
                  className={`pointer-events-none absolute bottom-0 h-[2.5px] rounded-pill bg-accent shadow-[0_-2px_8px_var(--accent-soft)] ${
                    small ? "right-1.5 left-1.5" : "right-2 left-2"
                  }`}
                  transition={spring.snap}
                />
              )}
            </button>
          );
        })}
      </div>
    </LayoutGroup>
  );
}
