// 生成一个「手机外壳」页：把 preview-mobile.html 放进精确尺寸的 iframe，
// 用无头浏览器截图核对移动端布局。
//
// 为什么不用 --window-size 直接截：headless Edge 对窄窗口有最小宽度钳制
// （要 390 实际给 504），viewport 尺寸根本不是手机的，排版结论就不可信。
// iframe 的宽度就是 iframe 内部文档的视口宽度，不受窗口最小值影响。
//
// 用法：node tools/shot-mobile.mjs [宽] [高] [主题]
//   例：node tools/shot-mobile.mjs 390 844 github

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "app", "dist");
const out = join(root, ".preview");

const width = Number(process.argv[2] ?? 390);
const height = Number(process.argv[3] ?? 844);
const theme = process.argv[4] ?? "";
const debug = process.argv.includes("--debug");

if (!existsSync(join(dist, "preview-mobile.html"))) {
  console.error("缺少 app/dist/preview-mobile.html，先跑 tools/gen-mobile-preview.mjs");
  process.exit(1);
}
mkdirSync(out, { recursive: true });

const src = debug
  ? `preview-mobile.html?debug=1${theme ? `&theme=${theme}` : ""}`
  : `preview-mobile.html${theme ? `?theme=${theme}` : ""}`;

// 追加任意 query（如 click=⋯|标签）来自动点开菜单后再截图
const extra = process.argv.find((a) => a.startsWith("--q="));
const frameSrc = extra
  ? `${src}${src.includes("?") ? "&" : "?"}${extra.slice(4)}`
  : src;

const shell = `<!doctype html>
<html><head><meta charset="utf-8"><style>
  html,body{margin:0;background:#2b2b2b}
  #frame{display:block;border:0;width:${width}px;height:${height}px;background:#fff}
</style></head>
<body><iframe id="frame" src="${frameSrc}"></iframe></body></html>`;

writeFileSync(join(dist, "__frame.html"), shell);

const edge = "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe";
// 文件名：中文词保留，符号（☰、⋯、|）换成小写 hex，
// 否则 ☰ 和 ⋯ 都会被压成 "_"，两个截图互相覆盖。
const suffix = extra
  ? "-" +
    extra
      .slice(4)
      .replace(/[^\w一-龥]+/g, (m) =>
        "_" + Array.from(m).map((c) => c.codePointAt(0).toString(16)).join("_") + "_",
      )
  : "";
const shot = join(
  out,
  `phone-${width}x${height}${theme ? "-" + theme : ""}${suffix}${debug ? "-debug" : ""}.png`,
);

// 必须带手机 UA：App 用 /Android|iPhone|iPad|iPod/ 判断移动端，UA 不对就渲染成桌面版，
// 截出来的排版和真机完全是两套东西。
const UA =
  "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) " +
  "Chrome/120.0.0.0 Mobile Safari/537.36";

execFileSync(
  edge,
  [
    "--headless=new",
    "--disable-gpu",
    "--hide-scrollbars",
    "--allow-file-access-from-files",
    `--user-agent=${UA}`,
    // 窗口给足，iframe 自己撑出手机尺寸，不受最小宽度钳制影响
    `--window-size=${width + 40},${height + 40}`,
    "--virtual-time-budget=8000",
    `--screenshot=${shot}`,
    `http://127.0.0.1:8731/__frame.html`,
  ],
  { stdio: "inherit" },
);

console.log("screenshot:", shot);
