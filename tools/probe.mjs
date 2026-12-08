// 一次性交互探针：在真实渲染的 preview-mobile.html 上跑一串 UI 动作，
// 把结果写进 <pre> 再用无头浏览器 dump-dom 读回来。
//
// 为什么需要：没有可自动化点击的真机，静态截图看不出「点了没反应」这类问题。
// 这个页面在 iframe 里拿到真实 DOM，能真的 dispatchEvent / click。
//
// 注意：`pnpm build` 会清空 app/dist，探针页必须每次 build 后重新生成，
// 所以入口脚本自己往 dist 里写页面。
//
// 用法：node tools/probe.mjs <probeBody.js> [宽] [高]
//   probeBody.js 里直接写语句，可用 d(iframe document)、w(iframe window)、
//   log(x)、sleep(ms)。
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "app", "dist");

const bodyFile = process.argv[2];
const width = Number(process.argv[3] ?? 390);
const height = Number(process.argv[4] ?? 844);
if (!bodyFile || !existsSync(bodyFile)) {
  console.error("用法: node tools/probe.mjs <probeBody.js> [宽] [高]");
  process.exit(1);
}
if (!existsSync(join(dist, "preview-mobile.html"))) {
  console.error("缺少 app/dist/preview-mobile.html，先跑 tools/gen-mobile-preview.mjs");
  process.exit(1);
}

// 探针体作为函数体内联：不用 eval 字符串拼接之外的花招，避免 CSP/转义问题
const body = readFileSync(bodyFile, "utf8");

const shell = `<!doctype html>
<html><head><meta charset="utf-8"><title>probe</title>
<style>body{font:12px ui-monospace,monospace;margin:0}#o{white-space:pre-wrap;padding:4px}</style></head>
<body>
<iframe id="f" src="/preview-mobile.html" style="width:${width}px;height:${height}px;border:0"></iframe>
<pre id="o">start
</pre>
<script>
var logs = [];
function log(x){ logs.push(typeof x === 'string' ? x : JSON.stringify(x)); document.getElementById('o').textContent = logs.join('\\n'); }
function sleep(ms){ return new Promise(function(r){ setTimeout(r, ms); }); }
var d = null, w = null;
setTimeout(async function(){
  // iframe 的 contentDocument 必须在加载完成后取：页面一解析就取会拿到 about:blank 那个空文档
  var ifr = document.getElementById('f');
  d = ifr.contentDocument;
  w = ifr.contentWindow;
  w.onerror = function(m, s, l){ log('ONERROR ' + m + ' @' + l); };
  w.addEventListener('unhandledrejection', function(e){ log('REJECT ' + String(e.reason)); });
  try {
${body}
  } catch (e) { log('THROWN ' + String((e && e.stack) || e)); }
  log('--- END ---');
}, 2200);
</script>
</body></html>`;

writeFileSync(join(dist, "__probe.html"), shell);

const edge = "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe";
const out = execFileSync(
  edge,
  [
    "--headless=new",
    "--disable-gpu",
    "--user-agent=Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
    "--virtual-time-budget=15000",
    "--dump-dom",
    "http://127.0.0.1:8731/__probe.html",
  ],
  { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] },
);

const m = /<pre id="o">([\s\S]*?)<\/pre>/.exec(out);
if (!m) {
  console.error("没能取到探针输出，页面可能没加载起来");
  process.exit(1);
}
// dump-dom 会把文本实体化，这里还原常见的几个
console.log(
  m[1]
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"'),
);
