import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/lib/i18n";
import type { Settings } from "@/lib/bindings";

// 服务端渲染时 zustand 只读商店的初始状态，所以把侧栏用的 useAppStore 换成读这里的假设置
const fake = vi.hoisted(() => ({ settings: null as Settings | null }));
vi.mock("@/stores/app", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/stores/app")>();
  const useAppStore = Object.assign(
    (selector: (state: ReturnType<typeof actual.useAppStore.getState>) => unknown) =>
      selector({ ...actual.useAppStore.getState(), settings: fake.settings }),
    actual.useAppStore,
  ) as typeof actual.useAppStore;
  return { ...actual, useAppStore };
});

import { SideRail } from "./Rail";

function renderRail() {
  return renderToString(
    <MemoryRouter>
      <SideRail />
    </MemoryRouter>,
  );
}

function withShowLab(showLab: boolean) {
  fake.settings = { appearance: { showLab } } as unknown as Settings;
}

afterEach(() => {
  fake.settings = null;
});

describe("侧栏的实验室入口跟着「显示实验室」开关", () => {
  it("开关关着（还没读到设置也算关）：没有实验室", () => {
    withShowLab(false);
    expect(renderRail()).not.toContain('href="/lab"');
    fake.settings = null;
    expect(renderRail()).not.toContain('href="/lab"');
  });

  it("开关开着：有实验室", () => {
    withShowLab(true);
    const html = renderRail();
    expect(html).toContain('href="/lab"');
    expect(html).toContain('href="/discover"');
  });
});
