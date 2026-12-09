import { describe, expect, it } from "vitest";
import { MAX_CUSTOM_NODES, MAX_NODE_URL_LEN, validateLinkNodeUrl } from "./linkNodeUrl";

describe("validateLinkNodeUrl", () => {
  it("normalizes valid relay URLs including private and loopback addresses", () => {
    expect(validateLinkNodeUrl("  TCP://Example.COM:11010  ")).toEqual({
      ok: true,
      normalized: "tcp://example.com:11010",
    });
    expect(validateLinkNodeUrl("wss://Relay.Example.org:443/ws/node")).toEqual({
      ok: true,
      normalized: "wss://relay.example.org:443/ws/node",
    });
    expect(validateLinkNodeUrl("tcp://192.168.1.50:11010")).toEqual({
      ok: true,
      normalized: "tcp://192.168.1.50:11010",
    });
    expect(validateLinkNodeUrl("udp://127.0.0.1:11010")).toEqual({
      ok: true,
      normalized: "udp://127.0.0.1:11010",
    });
    expect(validateLinkNodeUrl("quic://[2001:db8::1]:11012")).toEqual({
      ok: true,
      normalized: "quic://[2001:db8::1]:11012",
    });
  });

  it("rejects empty, overlong, flag-like, whitespace, invalid scheme, and bad host/port inputs", () => {
    expect(MAX_CUSTOM_NODES).toBe(8);
    expect(validateLinkNodeUrl("   ")).toEqual({ ok: false, code: "empty" });
    expect(validateLinkNodeUrl(`tcp://${"a".repeat(MAX_NODE_URL_LEN)}.com:11010`)).toEqual({
      ok: false,
      code: "tooLong",
    });
    expect(validateLinkNodeUrl("-p tcp://example.com:11010")).toEqual({
      ok: false,
      code: "startsWithDash",
    });
    expect(validateLinkNodeUrl("tcp://example.com:11010 --help")).toEqual({
      ok: false,
      code: "whitespace",
    });
    expect(validateLinkNodeUrl("http://example.com:80")).toEqual({
      ok: false,
      code: "scheme",
    });
    expect(validateLinkNodeUrl("tcp://example.com:11010/path")).toEqual({
      ok: false,
      code: "format",
    });
    expect(validateLinkNodeUrl("tcp://user@example.com:11010")).toEqual({
      ok: false,
      code: "format",
    });
    expect(validateLinkNodeUrl("tcp://example.com:0")).toEqual({
      ok: false,
      code: "format",
    });
    expect(validateLinkNodeUrl("tcp://example.com")).toEqual({
      ok: false,
      code: "format",
    });
  });
});
