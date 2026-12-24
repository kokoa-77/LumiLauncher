import { m } from "motion/react";
import { type KeyboardEvent, type ReactNode, useId, useRef } from "react";
import { spring } from "@/lib/motion";
import { playLumiSound } from "@/lib/sound";
import { Tooltip } from "./Tooltip";

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
}

interface SegmentedProps<T extends string> {
  value: T;
  options: SegmentedOption<T>[];
  onChange: (value: T) => void;
  label: string;
  /** 占满父容器宽度、各选项等宽铺开 */
  fullWidth?: boolean;
  /** 紧凑工具栏 h-8（默认主栏 h-9） */
  size?: "sm" | "md";
  /** 仅展示图标，文本保留给无障碍与悬浮提示 */
  iconOnly?: boolean;
}

/**
 * 唯一的单选切换（二级筛选，2–5 个固定条件）：凹槽 lumi-mat-well + 卡片材质的凸起滑块 + 选中色字。
 * 只有这一种外观；多选条件、数量多到要换行的一排用 ActionChip。
 */
export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
  fullWidth = false,
  size = "md",
  iconOnly = false,
}: SegmentedProps<T>) {
  const id = useId();
  const groupRef = useRef<HTMLFieldSetElement>(null);
  const trackH = size === "sm" ? "h-8" : "h-9";
  const btnH = size === "sm" ? "h-[24px]" : "h-[28px]";

  const onKeyDown = (event: KeyboardEvent<HTMLFieldSetElement>) => {
    const enabled = options.filter((o) => !o.disabled);
    if (enabled.length < 2) return;
    const currentIdx = enabled.findIndex((o) => o.value === value);
    let nextIdx = -1;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      nextIdx = (currentIdx + 1 + enabled.length) % enabled.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      nextIdx = (currentIdx - 1 + enabled.length) % enabled.length;
    } else if (event.key === "Home") {
      nextIdx = 0;
    } else if (event.key === "End") {
      nextIdx = enabled.length - 1;
    } else {
      return;
    }
    event.preventDefault();
    const next = enabled[nextIdx];
    if (!next) return;
    playLumiSound("tick");
    onChange(next.value);
    groupRef.current?.querySelector<HTMLButtonElement>(`[data-seg="${next.value}"]`)?.focus();
  };

  return (
    <fieldset
      ref={groupRef}
      onKeyDown={onKeyDown}
      className={`${fullWidth ? "flex w-full" : "inline-flex shrink-0"} ${trackH} items-center rounded-pill lumi-mat-well p-[3px]`}
    >
      <legend className="sr-only">{label}</legend>
      {options.map((option) => {
        const active = option.value === value;
        const btn = (
          <button
            key={option.value}
            type="button"
            data-seg={option.value}
            aria-pressed={active}
            aria-label={iconOnly ? option.label : undefined}
            disabled={option.disabled}
            onClick={() => {
              if (!active) playLumiSound("tick");
              onChange(option.value);
            }}
            className={`relative inline-flex items-center justify-center gap-1.5 ${btnH} whitespace-nowrap rounded-pill lumi-press transition-[color,scale] duration-(--motion-press) disabled:cursor-default disabled:opacity-45 ${
              iconOnly
                ? size === "sm"
                  ? "w-7 px-0"
                  : "w-8 px-0"
                : fullWidth
                  ? "flex-1 px-2 text-xs"
                  : size === "sm"
                    ? "px-3 text-xs"
                    : "px-3.5 text-sm"
            } ${active ? "font-medium text-sel-fg" : "text-fg-muted enabled:hover:text-fg"}`}
          >
            {active && (
              <m.span
                layoutId={`segmented-${id}`}
                layoutDependency={value}
                className="lumi-mat-card absolute inset-0 rounded-pill"
                transition={spring.snap}
              />
            )}
            <span className="relative inline-flex items-center gap-1.5">
              {option.icon}
              {!iconOnly && <span>{option.label}</span>}
            </span>
          </button>
        );
        return iconOnly ? (
          <Tooltip key={option.value} label={option.label} side="top">
            {btn}
          </Tooltip>
        ) : (
          btn
        );
      })}
    </fieldset>
  );
}
