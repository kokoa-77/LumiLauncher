export const MAX_CUSTOM_NODES = 8;
export const MAX_NODE_URL_LEN = 256;

export type NodeUrlErrorCode =
  | "empty"
  | "tooLong"
  | "startsWithDash"
  | "whitespace"
  | "scheme"
  | "format";

export type NodeUrlValidation =
  | { ok: true; normalized: string }
  | { ok: false; code: NodeUrlErrorCode };

const ALLOWED_SCHEMES = new Set(["tcp", "udp", "ws", "wss", "quic"]);

function hasControlOrWhitespace(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f || /\s/.test(text[i] ?? "")) {
      return true;
    }
  }
  return false;
}

function parsePort(portRaw: string): number | null {
  if (!portRaw || !/^\d+$/.test(portRaw)) return null;
  const port = Number.parseInt(portRaw, 10);
  if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
  return port;
}

function normalizeHost(hostRaw: string): string | null {
  if (!hostRaw || hostRaw.length > 253) return null;
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(hostRaw)) {
    const octets = hostRaw.split(".").map((n) => Number.parseInt(n, 10));
    if (octets.some((n) => !Number.isInteger(n) || n > 255)) return null;
    return octets.join(".");
  }
  const labels = hostRaw.split(".");
  const valid = labels.every(
    (label) =>
      label.length > 0 &&
      label.length <= 63 &&
      /^[a-zA-Z0-9-]+$/.test(label) &&
      !label.startsWith("-") &&
      !label.endsWith("-"),
  );
  return valid ? hostRaw.toLowerCase() : null;
}

function parseAuthority(authority: string): { host: string; port: number } | null {
  if (authority.startsWith("[")) {
    const closeIdx = authority.indexOf("]");
    if (closeIdx < 0) return null;
    const ipRaw = authority.slice(1, closeIdx);
    const tail = authority.slice(closeIdx + 1);
    if (!tail.startsWith(":")) return null;
    const port = parsePort(tail.slice(1));
    if (port === null) return null;
    try {
      const parsed = new URL(`http://[${ipRaw}]:${port}`);
      return { host: parsed.hostname.toLowerCase(), port };
    } catch {
      return null;
    }
  }

  const colonIdx = authority.lastIndexOf(":");
  if (colonIdx <= 0) return null;
  const hostRaw = authority.slice(0, colonIdx);
  const portRaw = authority.slice(colonIdx + 1);
  if (hostRaw.includes(":") || hostRaw.includes("[") || hostRaw.includes("]")) return null;
  const port = parsePort(portRaw);
  const host = normalizeHost(hostRaw);
  if (port === null || host === null) return null;
  return { host, port };
}

/** 校验并规范化单条自定义中转节点地址（允许内网与回环地址），规则与后端 `validate_node_url` 一致。 */
export function validateLinkNodeUrl(raw: string): NodeUrlValidation {
  const value = raw.trim();
  if (!value) return { ok: false, code: "empty" };
  if (value.length > MAX_NODE_URL_LEN) return { ok: false, code: "tooLong" };
  if (value.startsWith("-")) return { ok: false, code: "startsWithDash" };
  if (hasControlOrWhitespace(value)) return { ok: false, code: "whitespace" };

  const schemeSep = value.indexOf("://");
  if (schemeSep < 0) return { ok: false, code: "scheme" };
  const scheme = value.slice(0, schemeSep).toLowerCase();
  if (!ALLOWED_SCHEMES.has(scheme)) return { ok: false, code: "scheme" };

  const rest = value.slice(schemeSep + 3);
  if (rest.includes("@") || rest.includes("?") || rest.includes("#")) {
    return { ok: false, code: "format" };
  }

  const slashIdx = rest.indexOf("/");
  let authority = rest;
  let path = "";
  if (slashIdx >= 0) {
    if (scheme !== "ws" && scheme !== "wss") return { ok: false, code: "format" };
    const tail = rest.slice(slashIdx + 1);
    if (!/^[A-Za-z0-9\-._~/]*$/.test(tail)) return { ok: false, code: "format" };
    authority = rest.slice(0, slashIdx);
    path = `/${tail}`;
  }

  const parsed = parseAuthority(authority);
  if (!parsed) return { ok: false, code: "format" };
  return { ok: true, normalized: `${scheme}://${parsed.host}:${parsed.port}${path}` };
}
