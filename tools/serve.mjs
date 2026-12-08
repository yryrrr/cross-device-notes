// 静态服务器：给 tools/probe.mjs、tools/shot-mobile.mjs 提供 http://127.0.0.1:8731/。
//
// 为什么必须走 http 而不是 file://：无头浏览器在 file:// 下把每个文件都当独立源，
// 外层页拿不到 iframe 的 contentDocument（探针读不到 DOM），
// 也不能从不同「源」访问 dist/assets 下的模块。
import { createServer } from "node:http";
import { existsSync, readFileSync, statSync } from "node:fs";
import { extname, join, normalize } from "node:path";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "app", "dist");
export const PORT = Number(process.env.PREVIEW_PORT ?? 8731);

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".woff2": "font/woff2",
  ".map": "application/json",
};

export function createStaticServer() {
  return createServer((req, res) => {
    const url = decodeURIComponent((req.url ?? "/").split("?")[0]);
    // 归一化后再拼 root，挡掉 ../ 穿越
    const target = join(root, normalize(url).replace(/^([/\\])+/, ""));
    if (!target.startsWith(root) || !existsSync(target) || statSync(target).isDirectory()) {
      res.writeHead(404, { "content-type": "text/plain; charset=utf-8" });
      res.end("not found");
      return;
    }
    res.writeHead(200, {
      "content-type": TYPES[extname(target)] ?? "application/octet-stream",
      "cache-control": "no-store",
    });
    res.end(readFileSync(target));
  });
}

/** 端口已被占用（服务器还活着）时返回 true，调用方就不用再起一个。 */
export async function portIsServing(port = PORT) {
  try {
    const res = await fetch(`http://127.0.0.1:${port}/`, { method: "HEAD" });
    return res.status > 0;
  } catch {
    return false;
  }
}

/** 确保有服务器在跑；已在跑就直接返回，否则起一个并返回它。 */
export async function ensureServer(port = PORT) {
  if (await portIsServing(port)) return null;
  const server = createStaticServer();
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, "127.0.0.1", resolve);
  });
  return server;
}

// 直接 `node tools/serve.mjs` 时前台常驻
if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const server = createStaticServer();
  server.listen(PORT, "127.0.0.1", () => console.log(`预览服务 http://127.0.0.1:${PORT}/ （根目录 ${root}）`));
}
