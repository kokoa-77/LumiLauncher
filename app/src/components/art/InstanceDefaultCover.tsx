/*
 * Copyright (C) 2026 kokoa-77. All Rights Reserved.
 * Original Lumi cover emblems and artwork — excluded from GPL-3.0-only (see LICENSE §B and TRADEMARK.md).
 */
import { memo, useId } from "react";
import type { InstanceSummary } from "@/lib/bindings";
import { CoverEmblem, PIXEL_CREAM } from "./CoverEmblem";
import {
  COVER_EMBLEMS,
  COVER_PALETTES,
  type CoverEmblemId,
  type CoverPalette,
  type CoverPaletteId,
  resolveDefaultCover,
} from "./coverPresets";

export {
  COVER_EMBLEMS,
  COVER_PALETTES,
  CoverEmblem,
  type CoverEmblemId,
  type CoverPalette,
  type CoverPaletteId,
  resolveDefaultCover,
};

function hashString(input: string): number {
  let hash = 2166136261;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

/**
 * 全幅微光矢量默认封面（16:9 完整景深画布）：
 * - 当实例还没有高清游戏截图或自定义大图时展示，彻底取代死板的「纯色+单字」或「64×64 糊底邮票」；
 * - 若有世界小图标采样出的 `worldHue`，优先继承该世界的色相（保留「随世界变色」灵魂），否则使用实例预设/稳定色板。
 */
export const InstanceDefaultCover = memo(function InstanceDefaultCover({
  instance,
  bare = false,
  compact = false,
  worldHue,
  className = "",
}: {
  instance: Pick<InstanceSummary, "id" | "loader" | "coverPreset">;
  /** 实例页横幅只画背景光场，不画居中徽章（徽章放左边头像位） */
  bare?: boolean;
  /** 列表小缩略图模式 */
  compact?: boolean;
  /** 若有世界 64×64 图标采样出的色相且用户没指定预设，继承世界主色相 */
  worldHue?: number | null;
  className?: string;
}) {
  const uid = useId();
  const { emblem, palette, isCustomPreset } = resolveDefaultCover(instance);
  const terrainVariant = (hashString(instance.id) >>> 8) % 4;

  const useWorldTint = !isCustomPreset && worldHue != null;
  const deep = useWorldTint ? `oklch(0.2 0.038 ${worldHue})` : palette.deep;
  const mid = useWorldTint ? `oklch(0.31 0.068 ${worldHue})` : palette.mid;
  const glow = useWorldTint ? `oklch(0.75 0.14 ${worldHue})` : palette.glow;
  const accent = useWorldTint ? `oklch(0.88 0.08 ${worldHue})` : palette.accent;

  return (
    <div
      className={`relative size-full overflow-hidden ${className}`}
      style={{
        background: `linear-gradient(138deg, ${deep} 0%, ${mid} 100%)`,
      }}
    >
      {/* 4 种手绘微光地貌微场景：柔和大气渐变 + crispEdges 像素细节 */}
      <svg
        viewBox="0 0 360 202"
        preserveAspectRatio="xMidYMid slice"
        className="pointer-events-none absolute inset-0 size-full"
        aria-hidden
      >
        <defs>
          <radialGradient id={`glow-${uid}`} cx="50%" cy="44%" r="58%">
            <stop offset="0%" stopColor={glow} stopOpacity="0.36" />
            <stop offset="58%" stopColor={glow} stopOpacity="0.09" />
            <stop offset="100%" stopColor={glow} stopOpacity="0" />
          </radialGradient>
          {terrainVariant === 0 && (
            <linearGradient id={`ridge-far-${uid}`} x1="0%" y1="0%" x2="0%" y2="100%">
              <stop offset="0%" stopColor={accent} stopOpacity="0.22" />
              <stop offset="100%" stopColor={deep} stopOpacity="0.45" />
            </linearGradient>
          )}
          {terrainVariant !== 2 && (
            <linearGradient id={`mist-${uid}`} x1="0%" y1="0%" x2="0%" y2="100%">
              <stop offset="0%" stopColor={accent} stopOpacity="0" />
              <stop offset="55%" stopColor={accent} stopOpacity="0.14" />
              <stop offset="100%" stopColor={deep} stopOpacity="0.58" />
            </linearGradient>
          )}
          {terrainVariant === 2 && (
            <linearGradient id={`aurora-${uid}`} x1="0%" y1="100%" x2="100%" y2="0%">
              <stop offset="0%" stopColor={glow} stopOpacity="0" />
              <stop offset="32%" stopColor={glow} stopOpacity="0.34" />
              <stop offset="68%" stopColor={accent} stopOpacity="0.26" />
              <stop offset="100%" stopColor={accent} stopOpacity="0" />
            </linearGradient>
          )}
          {terrainVariant === 3 && (
            <radialGradient id={`moon-glow-${uid}`} cx="50%" cy="50%" r="50%">
              <stop offset="0%" stopColor={PIXEL_CREAM} stopOpacity="0.34" />
              <stop offset="55%" stopColor={glow} stopOpacity="0.14" />
              <stop offset="100%" stopColor={glow} stopOpacity="0" />
            </radialGradient>
          )}
        </defs>

        <rect width="360" height="202" fill={`url(#glow-${uid})`} />

        {terrainVariant === 0 && (
          /* 0 · 叠嶂雾岭 + 双阶梯像素云 + 非对称星点 */
          <>
            <path
              d="M0 136 Q58 112 128 130 T254 116 T360 128 V202 H0 Z"
              fill={`url(#ridge-far-${uid})`}
            />
            <rect x="0" y="132" width="360" height="32" fill={`url(#mist-${uid})`} />
            <path d="M0 156 Q88 138 184 152 T360 144 V202 H0 Z" fill={mid} fillOpacity="0.52" />
            <path d="M0 176 Q116 164 224 174 T360 168 V202 H0 Z" fill={deep} fillOpacity="0.68" />
            <g shapeRendering="crispEdges">
              {/* 左上像素积云 */}
              <rect x="44" y="42" width="36" height="6" fill={accent} fillOpacity="0.14" />
              <rect x="52" y="38" width="20" height="4" fill={PIXEL_CREAM} fillOpacity="0.2" />
              <rect x="38" y="46" width="48" height="4" fill={accent} fillOpacity="0.1" />
              {/* 右侧像素流云 */}
              <rect x="262" y="58" width="42" height="5" fill={accent} fillOpacity="0.14" />
              <rect x="274" y="54" width="22" height="4" fill={PIXEL_CREAM} fillOpacity="0.18" />
              <rect x="256" y="62" width="52" height="3" fill={accent} fillOpacity="0.09" />
              {/* 非对称像素星辰 */}
              <rect x="28" y="24" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.62" />
              <rect x="114" y="32" width="2" height="2" fill={accent} fillOpacity="0.52" />
              <rect x="218" y="22" width="3" height="3" fill={PIXEL_CREAM} fillOpacity="0.72" />
              <rect x="219" y="20" width="1" height="7" fill={accent} fillOpacity="0.28" />
              <rect x="216" y="23" width="7" height="1" fill={accent} fillOpacity="0.28" />
              <rect x="326" y="34" width="2" height="2" fill={accent} fillOpacity="0.58" />
            </g>
          </>
        )}

        {terrainVariant === 1 && (
          /* 1 · 真三面受光等距浮空体素小岛 + 垂挂根须像素 */
          <>
            <path d="M0 176 Q180 158 360 176 V202 H0 Z" fill={`url(#mist-${uid})`} />
            {/* 左侧浮空小岛 */}
            <polygon points="62,118 96,132 62,146 28,132" fill={accent} fillOpacity="0.34" />
            <polygon points="28,132 62,146 62,158 28,144" fill={glow} fillOpacity="0.22" />
            <polygon points="96,132 62,146 62,158 96,144" fill={deep} fillOpacity="0.58" />
            {/* 右上浮空小岛 */}
            <polygon points="292,98 332,114 292,130 252,114" fill={accent} fillOpacity="0.38" />
            <polygon points="252,114 292,130 292,144 252,128" fill={glow} fillOpacity="0.24" />
            <polygon points="332,114 292,130 292,144 332,128" fill={deep} fillOpacity="0.62" />
            {/* 近景小浮石 */}
            <polygon points="222,152 246,162 222,172 198,162" fill={accent} fillOpacity="0.26" />
            <polygon points="198,162 222,172 222,180 198,170" fill={glow} fillOpacity="0.18" />
            <polygon points="246,162 222,172 222,180 246,170" fill={deep} fillOpacity="0.55" />
            <g shapeRendering="crispEdges">
              {/* 左岛苔藓垂挂与根须像素 */}
              <rect x="44" y="150" width="3" height="6" fill={glow} fillOpacity="0.32" />
              <rect x="58" y="156" width="3" height="10" fill={accent} fillOpacity="0.28" />
              <rect x="74" y="151" width="3" height="7" fill={deep} fillOpacity="0.5" />
              <rect x="52" y="172" width="2" height="2" fill={accent} fillOpacity="0.4" />
              {/* 右岛垂挂根须像素 */}
              <rect x="272" y="136" width="3" height="8" fill={glow} fillOpacity="0.32" />
              <rect x="288" y="142" width="4" height="12" fill={accent} fillOpacity="0.3" />
              <rect x="306" y="137" width="3" height="7" fill={deep} fillOpacity="0.52" />
              <rect x="290" y="160" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.45" />
              {/* 漂浮星尘与小碎石 */}
              <rect x="132" y="42" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.55" />
              <rect x="234" y="34" width="2" height="2" fill={accent} fillOpacity="0.6" />
              <rect x="338" y="54" width="2" height="2" fill={accent} fillOpacity="0.42" />
            </g>
          </>
        )}

        {terrainVariant === 2 && (
          /* 2 · 斜向流光极光丝带 + 散落 2×2 / 3×3 像素萤火虫 */
          <>
            <path
              d="M-12 152 C74 114, 152 138, 232 82 C284 46, 326 42, 372 24 L372 68 C316 88, 272 98, 218 134 C146 180, 66 158, -12 184 Z"
              fill={`url(#aurora-${uid})`}
            />
            <path
              d="M16 146 C94 116, 168 132, 246 82 C292 52, 330 46, 366 32"
              stroke={PIXEL_CREAM}
              strokeOpacity="0.2"
              strokeWidth="2.5"
              fill="none"
            />
            <path d="M0 176 Q110 164 232 174 T360 166 V202 H0 Z" fill={deep} fillOpacity="0.62" />
            <g shapeRendering="crispEdges">
              {/* 极光带像素微晶 */}
              <rect x="256" y="72" width="3" height="3" fill={PIXEL_CREAM} fillOpacity="0.42" />
              <rect x="308" y="48" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.5" />
              {/* 2x2 / 3x3 发光像素萤火虫（外晕 + 亮芯） */}
              <rect x="34" y="138" width="5" height="5" fill={glow} fillOpacity="0.22" />
              <rect x="35" y="139" width="3" height="3" fill={PIXEL_CREAM} fillOpacity="0.82" />
              <rect x="86" y="158" width="4" height="4" fill={glow} fillOpacity="0.24" />
              <rect x="87" y="159" width="2" height="2" fill={accent} fillOpacity="0.88" />
              <rect x="134" y="144" width="4" height="4" fill={glow} fillOpacity="0.2" />
              <rect x="135" y="145" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.72" />
              <rect x="228" y="152" width="5" height="5" fill={glow} fillOpacity="0.26" />
              <rect x="229" y="153" width="3" height="3" fill={PIXEL_CREAM} fillOpacity="0.86" />
              <rect x="282" y="130" width="4" height="4" fill={glow} fillOpacity="0.22" />
              <rect x="283" y="131" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.8" />
              <rect x="322" y="154" width="4" height="4" fill={glow} fillOpacity="0.24" />
              <rect x="323" y="155" width="2" height="2" fill={accent} fillOpacity="0.82" />
            </g>
          </>
        )}

        {terrainVariant === 3 && (
          /* 3 · 阶梯像素松橡林剪影 + 柔光像素弯月 */
          <>
            <rect x="0" y="134" width="360" height="48" fill={`url(#mist-${uid})`} />
            <circle cx="294" cy="44" r="32" fill={`url(#moon-glow-${uid})`} />
            <g shapeRendering="crispEdges">
              {/* 像素弯月 */}
              <rect x="286" y="32" width="12" height="3" fill={PIXEL_CREAM} fillOpacity="0.88" />
              <rect x="283" y="35" width="7" height="3" fill={PIXEL_CREAM} fillOpacity="0.92" />
              <rect x="281" y="38" width="6" height="10" fill={PIXEL_CREAM} fillOpacity="0.94" />
              <rect x="283" y="48" width="7" height="3" fill={PIXEL_CREAM} fillOpacity="0.88" />
              <rect x="286" y="51" width="12" height="3" fill={PIXEL_CREAM} fillOpacity="0.82" />
              <rect x="298" y="35" width="4" height="2" fill={accent} fillOpacity="0.55" />
              <rect x="298" y="49" width="4" height="2" fill={accent} fillOpacity="0.55" />
              {/* 左天际疏星 */}
              <rect x="44" y="34" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.65" />
              <rect x="92" y="52" width="2" height="2" fill={accent} fillOpacity="0.5" />
              <rect x="148" y="28" width="2" height="2" fill={PIXEL_CREAM} fillOpacity="0.55" />
              {/* 远景像素松林（半透明剪影） */}
              <path
                d="M0 176 H18 V162 H24 V152 H30 V162 H36 V176 H66 V158 H74 V146 H82 V158 H90 V176 H244 V156 H254 V142 H264 V156 H274 V176 H308 V160 H318 V148 H328 V160 H338 V176 H360 V202 H0 Z"
                fill={mid}
                fillOpacity="0.48"
              />
              {/* 近景阶梯松树与圆冠橡树 */}
              <path
                d="M0 184 H12 V170 H18 V158 H24 V148 H30 V158 H36 V170 H42 V184 H56 V168 H64 V162 H80 V168 H88 V184 H116 V172 H122 V160 H128 V172 H134 V184 H230 V170 H238 V164 H254 V170 H262 V184 H284 V168 H290 V154 H296 V144 H302 V154 H308 V168 H314 V184 H334 V172 H342 V162 H350 V172 H360 V202 H0 Z"
                fill={deep}
                fillOpacity="0.72"
              />
              {/* 受月光边缘提亮 */}
              <rect x="294" y="144" width="4" height="10" fill={accent} fillOpacity="0.2" />
              <rect x="238" y="164" width="16" height="2" fill={accent} fillOpacity="0.16" />
              <rect x="64" y="162" width="16" height="2" fill={accent} fillOpacity="0.14" />
            </g>
          </>
        )}
      </svg>

      {!bare && (
        <div className="relative grid size-full place-items-center">
          <div
            className="grid place-items-center rounded-pill p-2.5 transition-transform duration-(--motion-enter) ease-out group-hover:scale-105"
            style={{
              background: `radial-gradient(circle, color-mix(in oklch, ${glow} 22%, transparent) 0%, transparent 72%)`,
            }}
          >
            <CoverEmblem
              emblem={emblem}
              accent={accent}
              glow={glow}
              className={compact ? "size-8" : "size-13"}
            />
          </div>
        </div>
      )}
    </div>
  );
});
