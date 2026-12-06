import { logError } from "./report";

type Unlisten = () => void;

/**
 * 同时订阅一组事件，每个订阅单独等：失败的记一行日志（写清是哪个域的哪个事件），
 * 成功的照常工作并收进取消列表。不会因为一个订阅失败而整个抛错、把已订上的监听漏掉。
 *
 * @param domain 写进日志的域名，比如「游戏」「补件」
 * @param subscriptions 事件名 → 发起订阅的函数（返回 `events.xxx.listen(...)` 的结果）
 * @returns 取消全部成功订阅的函数
 */
export async function listenEach(
  domain: string,
  subscriptions: Record<string, () => Promise<Unlisten>>,
): Promise<Unlisten> {
  const entries = Object.entries(subscriptions);
  // 包一层 then：订阅函数同步抛错也当成这一个订阅失败
  const results = await Promise.allSettled(
    entries.map(([, subscribe]) => Promise.resolve().then(subscribe)),
  );
  const stops: Unlisten[] = [];
  results.forEach((result, i) => {
    if (result.status === "fulfilled") stops.push(result.value);
    else logError(result.reason, `订阅${domain}事件 ${entries[i]?.[0]} 失败`);
  });
  return () => {
    for (const stop of stops) stop();
  };
}
