// 场景截图：在真实渲染的 preview-mobile.html 上先跑一段交互脚本，再整页截图。
//
// 与 probe.mjs 的区别：probe 只回收文本输出，这个把画面留下来。
// 与 shot-mobile.mjs 的区别：那个只能靠 ?click= 点一个按钮，
// 这个能跑任意脚本（插入内容、右键、开面板），适合核对「操作之后」的样子。
//
// 用法：node tools/shot-scene.mjs <probeBody.js> [宽] [高] [输出名] [--desktop]
//   默认用手机 UA（App 会渲染成移动端布局）；--desktop 换成桌面 UA。
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "app", "dist");
const out = join(root, ".preview");

const bodyFile = process.argv[2];
const width = Number(process.argv[3] ?? 1280);
const height = Number(process.argv[4] ?? 860);
const name = process.argv[5] && !process.argv[5].startsWith("--") ? process.argv[5] : "scene";
const desktop = process.argv.includes("--desktop");

if (!bodyFile || !existsSync(bodyFile)) {
  console.error("用法: node tools/shot-scene.mjs <probeBody.js> [宽] [高] [输出名] [--desktop]");
  process.exit(1);
}
if (!existsSync(join(dist, "preview-mobile.html"))) {
  console.error("缺少 app/dist/preview-mobile.html，先跑 tools/gen-mobile-preview.mjs");
  process.exit(1);
}
mkdirSync(out, { recursive: true });

const body = readFileSync(bodyFile, "utf8");

const shell = `<!doctype html>
<html><head><meta charset="utf-8"><title>scene</title>
<style>
  html,body{margin:0;background:#2b2b2b}
  #f{display:block;border:0;width:${width}px;height:${height}px;background:#fff}
</style></head>
<body>
<iframe id="f" src="/preview-mobile.html"></iframe>
<script>
function sleep(ms){ return new Promise(function(r){ setTimeout(r, ms); }); }
function log(){}
var d = null, w = null;
setTimeout(async function(){
  var ifr = document.getElementById('f');
  d = ifr.contentDocument; w = ifr.contentWindow;
  try {
${body}
  } catch (e) { console.error(e); }
}, 2200);
</script>
</body></html>`;

writeFileSync(join(dist, "__scene.html"), shell);

const MOBILE =
  "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36";
const DESKTOP =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

const shot = join(out, `${name}-${width}x${height}.png`);
const edge = "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe";

execFileSync(
  edge,
  [
    "--headless=new",
    "--disable-gpu",
    "--hide-scrollbars",
    `--user-agent=${desktop ? DESKTOP : MOBILE}`,
    `--window-size=${width + 40},${height + 60}`,
    "--virtual-time-budget=12000",
    `--screenshot=${shot}`,
    "http://127.0.0.1:8731/__scene.html",
  ],
  { stdio: ["ignore", "ignore", "ignore"] },
);

console.log("screenshot:", shot);
