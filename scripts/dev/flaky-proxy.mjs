#!/usr/bin/env node
// Fault-injection HTTP proxy for reproducing bad networks on this machine.
// Point Lumi's custom proxy at it (Settings → Download → Proxy → Custom, HTTP, 127.0.0.1:<port>).
// Only hosts that contain --match are affected; everything else is passed through untouched.
//
//   node scripts/dev/flaky-proxy.mjs --match maven.minecraftforge.net --drop-first 2
//   node scripts/dev/flaky-proxy.mjs --match maven.minecraftforge.net --delay 8000
//   node scripts/dev/flaky-proxy.mjs --match maven.minecraftforge.net --throttle 32
//   node scripts/dev/flaky-proxy.mjs --match maven.minecraftforge.net --block
//
// Options:
//   --port <n>        listen port (default 8899, always 127.0.0.1)
//   --match <text>    affected hosts contain this text (default: every host)
//   --drop-first <n>  close the first n matching connections without answering
//   --delay <ms>      wait this long before connecting matching hosts
//   --throttle <KiB>  limit matching downloads to this many KiB per second
//   --block           never connect matching hosts (close right away)

import http from "node:http";
import net from "node:net";

function readArgs(argv) {
  const opts = { port: 8899, match: "", dropFirst: 0, delay: 0, throttle: 0, block: false };
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i];
    const next = () => argv[(i += 1)];
    if (key === "--port") opts.port = Number(next());
    else if (key === "--match") opts.match = String(next() ?? "").toLowerCase();
    else if (key === "--drop-first") opts.dropFirst = Number(next());
    else if (key === "--delay") opts.delay = Number(next());
    else if (key === "--throttle") opts.throttle = Number(next());
    else if (key === "--block") opts.block = true;
    else {
      console.error(`unknown option: ${key}`);
      process.exit(2);
    }
  }
  return opts;
}

const opts = readArgs(process.argv.slice(2));
let matchedSoFar = 0;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Decide what to do with a connection to `host`; returns "pass", "drop" or "block". */
function verdict(host) {
  if (!host.toLowerCase().includes(opts.match)) return { action: "pass", matched: false };
  matchedSoFar += 1;
  if (opts.block) return { action: "block", matched: true };
  if (matchedSoFar <= opts.dropFirst) return { action: "drop", matched: true };
  return { action: "pass", matched: true };
}

/** Pipe `from` into `to`, at most `kib` KiB per second (0 = unlimited). */
function pipeLimited(from, to, kib) {
  if (!kib) {
    from.pipe(to);
    return;
  }
  const budget = kib * 1024;
  let sent = 0;
  let windowStart = Date.now();
  from.on("data", async (chunk) => {
    from.pause();
    const elapsed = Date.now() - windowStart;
    if (elapsed >= 1000) {
      windowStart = Date.now();
      sent = 0;
    } else if (sent + chunk.length > budget) {
      await sleep(1000 - elapsed);
      windowStart = Date.now();
      sent = 0;
    }
    sent += chunk.length;
    to.write(chunk, () => from.resume());
  });
  from.on("end", () => to.end());
}

function log(kind, host, action, matched) {
  const tag = matched ? `#${matchedSoFar}` : "  ";
  console.log(`${new Date().toISOString()} ${tag} ${kind.padEnd(7)} ${action.padEnd(5)} ${host}`);
}

const server = http.createServer(async (req, res) => {
  // Plain http:// requests (rare: Lumi talks https). Forward as-is.
  let target;
  try {
    target = new URL(req.url);
  } catch {
    res.writeHead(400).end();
    return;
  }
  const { action, matched } = verdict(target.hostname);
  log("HTTP", target.hostname, action, matched);
  if (action !== "pass") {
    req.socket.destroy();
    return;
  }
  if (matched && opts.delay) await sleep(opts.delay);
  const upstream = http.request(target, { method: req.method, headers: req.headers }, (up) => {
    res.writeHead(up.statusCode ?? 502, up.headers);
    pipeLimited(up, res, matched ? opts.throttle : 0);
  });
  upstream.on("error", () => res.destroy());
  req.pipe(upstream);
});

server.on("connect", async (req, client, head) => {
  // https:// goes through CONNECT host:port tunnels.
  const [host, portText] = String(req.url).split(":");
  const { action, matched } = verdict(host);
  log("CONNECT", req.url, action, matched);
  if (action !== "pass") {
    client.destroy();
    return;
  }
  if (matched && opts.delay) await sleep(opts.delay);
  const upstream = net.connect(Number(portText) || 443, host, () => {
    client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
    if (head?.length) upstream.write(head);
    pipeLimited(upstream, client, matched ? opts.throttle : 0);
    client.pipe(upstream);
  });
  const close = () => {
    client.destroy();
    upstream.destroy();
  };
  upstream.on("error", close);
  client.on("error", close);
});

server.listen(opts.port, "127.0.0.1", () => {
  console.log(`flaky proxy on 127.0.0.1:${opts.port}`, JSON.stringify(opts));
});
