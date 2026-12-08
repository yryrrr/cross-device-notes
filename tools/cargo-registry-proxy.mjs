// cargo-registry-proxy.mjs
// 用 Node 自带的 OpenSSL TLS 拉取 crates.io 稀疏索引与 crate 包，
// 再以纯 HTTP 提供给 cargo，从而绕开沙箱里 schannel 的 SEC_E_NO_CREDENTIALS。
import http from "node:http";
import https from "node:https";

const PORT = Number(process.env.PORT || 8787);
const UA = "cargo 1.100.0 (registry proxy)";

const INDEX_BASE = "https://index.crates.io";      // 稀疏索引（flat，/{crate}）
const DL_BASE = "https://static.crates.io/crates"; // {crate}/{crate}-{version}.crate

function httpsGet(url, binary = false) {
  return new Promise((resolve, reject) => {
    const req = https.get(
      url,
      { headers: { "user-agent": UA, accept: "*/*" } },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          const buf = Buffer.concat(chunks);
          if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
            // 跟随重定向
            httpsGet(new URL(res.headers.location, url).toString(), binary).then(resolve, reject);
            return;
          }
          resolve({ status: res.statusCode, body: binary ? buf : buf.toString("utf8"), headers: res.headers });
        });
      }
    );
    req.on("error", reject);
    req.setTimeout(30000, () => req.destroy(new Error("timeout")));
  });
}

const server = http.createServer(async (req, res) => {
  const url = req.url || "/";
  try {
    if (url === "/index/config.json") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ dl: `http://127.0.0.1:${PORT}/dl`, api: "https://crates.io" }));
      return;
    }
    if (url.startsWith("/index/")) {
      const crate = decodeURIComponent(url.slice("/index/".length));
      const r = await httpsGet(`${INDEX_BASE}/${crate}`, false);
      if (r.status === 404) {
        res.writeHead(404, { "content-type": "text/plain" });
        res.end("Not Found");
        return;
      }
      res.writeHead(r.status || 200, { "content-type": "text/plain; charset=utf-8" });
      res.end(r.body);
      return;
    }
    if (url.startsWith("/dl/")) {
      let crate, version;
      // cargo 实际请求格式：/dl/{crate}/{version}/download
      const mDownload = url.match(/^\/dl\/([^/]+)\/([^/]+)\/download$/);
      // 兼容直接给文件名：/dl/{crate}/{crate}-{version}.crate
      const mFile = url.match(/^\/dl\/([^/]+)\/([^/]+)\.crate$/);
      if (mDownload) {
        crate = mDownload[1];
        version = mDownload[2];
      } else if (mFile) {
        crate = mFile[1];
        version = mFile[2].replace(/^.*-(\d+\.\d+\.\d+.*)$/, "$1");
      } else {
        res.writeHead(400); res.end("bad dl path: " + url); return;
      }
      const file = `${crate}-${version}.crate`;
      const r = await httpsGet(`${DL_BASE}/${crate}/${file}`, true);
      if (r.status === 404) {
        res.writeHead(404); res.end("Not Found"); return;
      }
      res.writeHead(r.status || 200, { "content-type": "application/octet-stream" });
      res.end(r.body);
      return;
    }
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("unknown path " + url);
  } catch (e) {
    res.writeHead(502, { "content-type": "text/plain" });
    res.end("proxy error: " + e.message);
  }
});

server.listen(PORT, "127.0.0.1", () => {
  console.log(`cargo registry proxy listening on http://127.0.0.1:${PORT}`);
});
