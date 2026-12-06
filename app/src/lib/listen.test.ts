import { describe, expect, it, vi } from "vitest";

const logError = vi.hoisted(() => vi.fn());
vi.mock("./report", () => ({ logError }));

import { listenEach } from "./listen";

describe("listenEach", () => {
  it("一个订阅失败只丢它自己，其余的能取消", async () => {
    const stopA = vi.fn();
    const stopC = vi.fn();
    const stop = await listenEach("测试", {
      a: async () => stopA,
      b: async () => {
        throw new Error("boom");
      },
      c: () => Promise.resolve(stopC),
    });

    expect(logError).toHaveBeenCalledTimes(1);
    expect(logError).toHaveBeenCalledWith(expect.any(Error), "订阅测试事件 b 失败");
    stop();
    expect(stopA).toHaveBeenCalledTimes(1);
    expect(stopC).toHaveBeenCalledTimes(1);
  });

  it("订阅函数同步抛错也只算它自己失败", async () => {
    logError.mockClear();
    const stopA = vi.fn();
    const stop = await listenEach("测试", {
      a: async () => stopA,
      b: () => {
        throw new Error("sync");
      },
    });
    expect(logError).toHaveBeenCalledTimes(1);
    stop();
    expect(stopA).toHaveBeenCalledTimes(1);
  });
});
