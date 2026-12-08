// 下载移动端工具链（JDK + Android cmdline-tools）到 tools/android-dl/
// 用法: node tools/download-mobile-tools.mjs
import { createWriteStream } from "node:fs";
import { mkdir, stat } from "node:fs/promises";
import { dirname, join } from "node:path";
import { pipeline } from "node:stream/promises";

const OUT = "tools/android-dl";

// GitHub 直连在这台机器上只有 ~60KB/s，走 ghfast.top 镜像实测 ~1MB/s。
// Google 的 dl.google.com 直连本来就快，不加镜像。
const GH = (u) => `https://ghfast.top/${u}`;

const TARGETS = [
  {
    name: "jdk17.zip",
    url: GH(
      "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1%2B2/OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.zip",
    ),
  },
  {
    name: "cmdline-tools.zip",
    url: "https://dl.google.com/android/repository/commandlinetools-win-11076708_latest.zip",
    size: 131999908,
  },
  {
    name: "platform-tools.zip",
    url: "https://dl.google.com/android/repository/platform-tools-latest-windows.zip",
  },
];

async function exists(p) {
  try {
    const s = await stat(p);
    return s.size;
  } catch {
    return 0;
  }
}

async function download({ name, url, size }) {
  const dest = join(OUT, name);
  const have = await exists(dest);
  // 只有完整下载过才跳过：留一半的残留文件必须重下。
  if (have > 0 && (!size || have >= size * 0.999)) {
    console.log(`[skip] ${name} 已完整 ${(have / 1048576).toFixed(1)}MB`);
    return;
  }
  if (have > 0) console.log(`[redo] ${name} 残留 ${(have / 1048576).toFixed(1)}MB，重下`);
  console.log(`[get ] ${name} <- ${url}`);
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`${name}: HTTP ${res.status}`);
  const total = Number(res.headers.get("content-length") || 0);
  let got = 0;
  let lastPct = -1;
  const ws = createWriteStream(dest);
  const reader = res.body.getReader();
  const pump = (async () => {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      got += value.length;
      if (!ws.write(Buffer.from(value))) {
        await new Promise((r) => ws.once("drain", r));
      }
      if (total) {
        const pct = Math.floor((got / total) * 100);
        if (pct >= lastPct + 10) {
          lastPct = pct;
          console.log(`       ${name} ${pct}% (${(got / 1048576).toFixed(1)}MB)`);
        }
      }
    }
    ws.end();
    await new Promise((r) => ws.once("finish", r));
  })();
  await pump;
  console.log(`[done] ${name} ${(got / 1048576).toFixed(1)}MB`);
}

await mkdir(OUT, { recursive: true });
for (const t of TARGETS) {
  try {
    await download(t);
  } catch (e) {
    console.error(`[FAIL] ${t.name}: ${e.message}`);
    process.exitCode = 1;
  }
}
console.log("all done");
