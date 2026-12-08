// 生成 app/dist/preview-mobile.html：给真实 App 组件喂假 IPC 和假数据，
// 用无头浏览器按手机尺寸截图核对布局。dist 每次 build 都会被清空，
// 所以这个脚本在 build 之后跑，从 index.html 里取当前的 asset 文件名。
//
// 用法：node tools/gen-mobile-preview.mjs

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "app", "dist");
const indexHtml = readFileSync(join(dist, "index.html"), "utf8");

const script = indexHtml.match(/src="([^"]*index-[^"]*\.js)"/)?.[1];
const css = indexHtml.match(/href="([^"]*index-[^"]*\.css)"/)?.[1];
const preload = indexHtml.match(/href="([^"]*dist-[^"]*\.js)"/)?.[1];
if (!script || !css) {
  console.error("找不到 assets 路径，index.html 可能不是 vite 产物");
  process.exit(1);
}

const html = `<!doctype html>
<html lang="zh-CN" data-theme="github">
  <head>
    <meta charset="UTF-8" />
    <meta
      name="viewport"
      content="width=device-width, initial-scale=1.0, maximum-scale=1.0, user-scalable=no, viewport-fit=cover"
    />
    <title>移动端预览（假 IPC）</title>
    <script>
      // @tauri-apps/api 只依赖 __TAURI_INTERNALS__ 的四个方法，补齐即可让真实组件跑起来。
      (function () {
        var callbacks = new Map();
        var nextId = 1;
        window.__TAURI_INTERNALS__ = {
          transformCallback: function (cb, once) {
            var id = nextId++;
            callbacks.set(id, { cb: cb, once: !!once });
            return id;
          },
          unregisterCallback: function (id) {
            callbacks.delete(id);
          },
          convertFileSrc: function (p) {
            return p;
          },
          invoke: function (cmd, args) {
            return window.__mockInvoke(cmd, args || {});
          },
        };
      })();
    </script>
    <style>
      html, body { background: #fff; margin: 0 }
      html[data-theme=night], html[data-theme=nocturne] { background: #211d25 }
    </style>
    <script>
      // ?theme=night —— 预览页直接切主题，不用手动点菜单。
      // 同时写进 localStorage（App 挂载时读它）和 <html data-theme>（首帧底色）。
      (function () {
        var t = new URLSearchParams(location.search).get("theme");
        if (!t) return;
        document.documentElement.dataset.theme = t;
        try {
          localStorage.setItem("note-app.theme", t);
        } catch (e) {}
      })();
    </script>
    <script>
      var now = Math.floor(Date.now() / 1000);
      var NOTES = [
        { path: "事件检测部署手册.md", title: "事件检测部署手册", modified_at: now - 300 },
        { path: "harbor 私有仓库搭建.md", title: "harbor 私有仓库搭建", modified_at: now - 4000 },
        { path: "每周复盘 11-24.md", title: "每周复盘 11-24", modified_at: now - 90000 },
        { path: "读书笔记/深度工作.md", title: "深度工作", modified_at: now - 900000 },
      ];
      var BODY = [
        "# 事件检测部署手册",
        "",
        "正文示例：检查字库、**粗体**、*斜体* 与行距，Inline \`libdetector.so\` 与链接。",
        "",
        "## 一、准备工作",
        "",
        "初始化块：先确认 openEuler 版本与 NPU 驱动。",
        "",
        "\`\`\`sh",
        "scp_sh/ssh.sh $ip",
        "\`\`\`",
        "",
        // 代码块顶栏（语言 + 复制 + 折叠）与图表渲染的核对样例
        "\`\`\`mermaid",
        "graph LR",
        "  A[采集] --> B[事件检测]",
        "  B --> C[告警]",
        "\`\`\`",
        "",
        "\`\`\`javascript",
        "const x = 1;",
        "console.log(x);",
        "\`\`\`",
        "",
        "| 服务 | 端口 |",
        "| --- | --- |",
        "| hj 算法 | 8080 |",
        "",
        "#运维 #harbor部署",
      ].join("\\n");

      // ?native=1 时装一个假的 Android 原生桥（对应 MainActivity 里的 noteAppAndroid），
      // 用来在浏览器里截「有原生能力时」的界面（导出到手机、分享进捕捉等）。
      // 不装时 hasNativeBridge() 为 false，走网页降级分支。
      if (new URLSearchParams(location.search).has("native")) {
        var calls = (window.__nativeCalls = []);
        // 无头浏览器里 window.confirm 会把页面卡死（没人点按钮），
        // 所以预览页把 confirm 固定为「确定」、alert 记进 calls，让带确认的流程能跑完。
        // ?confirm=no 让 confirm 一律返回 false，用来走「取消/分享」那条分支。
        var yes = new URLSearchParams(location.search).get("confirm") !== "no";
        window.confirm = function (m) { calls.push("confirm(" + (yes ? "ok" : "cancel") + "):" + String(m).split("\\n")[0]); return yes; };
        window.alert = function (m) { calls.push("alert:" + String(m).split("\\n")[0]); };
        window.noteAppAndroid = {
          isAndroid: function () { return true; },
          notifyReady: function () { calls.push("notifyReady"); },
          takeSharedText: function () { return ""; },
          toast: function (m) { calls.push("toast:" + m); },
          copyText: function (t) { calls.push("copyText:" + t.length); },
          saveFileWithPicker: function (p, n, m) {
            calls.push("save:" + n);
            // 模拟用户在 SAF 里选了位置：异步回调，走前端的 Promise
            setTimeout(function () {
              window.__noteAppNative &&
                window.__noteAppNative.onFileSaved(
                  "content://com.android.externalstorage.documents/document/primary%3ADownload%2F" + n
                );
            }, 300);
          },
          shareFile: function (p, m, t) { calls.push("share:" + t); },
        };
      }

      window.__mockInvoke = function (cmd, args) {
        switch (cmd) {
          case "settings_get":
            return Promise.resolve({
              last_vault: "D:/dsh-01/知识库/事件检测系统",
              // 后端的 theme 会覆盖 localStorage，所以 ?theme= 必须同步到这里，
              // 否则截图永远是默认主题（App.tsx 读 settings_get 的 theme 并 setTheme）
              theme:
                new URLSearchParams(location.search).get("theme") || "github",
              recent: ["事件检测部署手册.md"],
              font_scale: 1,
            });
          case "get_vault":
            return Promise.resolve({
              vault_id: "v1",
              root: "D:/dsh-01/知识库/事件检测系统",
              created_at: 0,
              device_id: "d1",
              e2ee_enabled: false,
              sidecar: null,
              read_only: false,
            });
          case "list_notes":
            return Promise.resolve(NOTES);
          case "read_note":
            return Promise.resolve(BODY);
          case "e2ee_status":
            return Promise.resolve({
              enabled: false,
              unlocked: false,
              has_password: false,
              algo: "argon2id",
            });
          case "history_lock_status":
            return Promise.resolve({ unlocked: false, has_password: false });
          case "list_attachments":
          case "list_history":
          case "list_trash":
            return Promise.resolve([]);
          case "tag_cloud":
            return Promise.resolve([
              { tag: "运维", count: 3 },
              { tag: "harbor部署", count: 1 },
            ]);
          case "lan_status":
            return Promise.resolve({
              running: true,
              port: 8765,
              token: "K7M2QX",
              urls: ["http://192.168.1.20:8765", "http://10.0.2.15:8765"],
              root: "D:/dsh-01/知识库/事件检测系统",
            });
          case "settings_remember":
            return Promise.resolve(["事件检测部署手册.md"]);
          case "export_vault_zip":
            // 移动端导出：后端打成 zip 后回传路径与统计
            return Promise.resolve({
              path: "/data/user/0/com.www.app/cache/exports/note-app-1765000000.zip",
              bytes: 2 * 1024 * 1024,
              entries: 12,
              notes: 4,
              attachments: 1,
            });
          default:
            return Promise.resolve(null);
        }
      };
    </script>
    <script type="module" crossorigin src="${script}"></script>
    ${preload ? `<link rel="modulepreload" crossorigin href="${preload}" />` : ""}
    <link rel="stylesheet" crossorigin href="${css}" />
  </head>
  <body>
    <div id="root"></div>
    <script>
      // ?calls=1：把原生桥收到的调用（以及被拦下的 confirm/alert）打印成浮层，
      // 用于核对「点导出/分享/保存」到底走了哪些原生方法、顺序对不对。
      if (new URLSearchParams(location.search).has("calls")) {
        setTimeout(function () {
          var box = document.createElement("pre");
          box.id = "__calls";
          box.style.cssText =
            "position:fixed;left:0;bottom:0;z-index:99999;margin:0;padding:6px;" +
            "background:#000;color:#0f0;font:10px monospace;max-height:52vh;" +
            "overflow:auto;width:100%;box-sizing:border-box;white-space:pre-wrap";
          box.textContent =
            "native calls:\\n" + ((window.__nativeCalls || []).join("\\n") || "(无)");
          document.body.appendChild(box);
        }, 4000);
      }
    </script>
    <script>
      // ?debug=1：量出视口与文档宽度，并把超出视口的元素标红，
      // 用来定位「谁把页面撑宽了」。结果直接画在截图上。
      if (location.search.includes("debug")) {
        setTimeout(function () {
          var vw = document.documentElement.clientWidth;
          var sw = document.documentElement.scrollWidth;
          var wide = [];
          document.querySelectorAll("body *").forEach(function (el) {
            var r = el.getBoundingClientRect();
            if (r.width === 0) return;
            if (r.right > vw + 0.5) {
              wide.push({
                el: el,
                right: r.right,
                label:
                  el.tagName.toLowerCase() +
                  "." +
                  String(
                    el.className && el.className.baseVal !== undefined
                      ? el.className.baseVal
                      : el.className || ""
                  ).split(" ")[0] +
                  " w=" + Math.round(r.width) +
                  " r=" + Math.round(r.right) +
                  " pos=" + getComputedStyle(el).position,
              });
            }
          });
          wide.sort(function (a, b) { return b.right - a.right; });
          wide.slice(0, 6).forEach(function (w) {
            w.el.style.outline = "2px solid red";
          });
          // 另外列出「本身比视口还宽」的元素 —— 溢出的根因通常在这里，
          // 而它们的 right 未必最大（比如被父级 transform 移出屏幕的固定层）。
          var fat = [];
          document.querySelectorAll("body *").forEach(function (el) {
            var r = el.getBoundingClientRect();
            if (r.width <= vw + 0.5) return;
            var cs = getComputedStyle(el);
            fat.push(
              Math.round(r.width) + "px " +
                el.tagName.toLowerCase() + "." +
                String(
                  el.className && el.className.baseVal !== undefined
                    ? el.className.baseVal
                    : el.className || ""
                ).split(" ")[0] +
                " " + cs.position +
                " minw=" + cs.minWidth +
                " disp=" + cs.display
            );
          });
          fat.sort(function (a, b) { return parseInt(b) - parseInt(a); });
          var box = document.createElement("pre");
          box.style.cssText =
            "position:fixed;left:0;bottom:0;z-index:9999;margin:0;padding:6px;" +
            "background:#000;color:#0f0;font:10px monospace;max-height:46vh;overflow:auto;width:100%;box-sizing:border-box";
          box.textContent =
            "viewport=" + vw + " scrollWidth=" + sw + "\\n" +
            "-- 右边界超出的 --\\n" +
            wide.slice(0, 6).map(function (w) { return w.label; }).join("\\n") +
            "\\n-- 自身宽于视口 --\\n" +
            fat.slice(0, 10).join("\\n");
          document.body.appendChild(box);
        }, 2500);
      }
    </script>
    <script>
      // ?click=捕捉|主题 —— 按按钮文字依次点击，用来截「菜单/浮层打开后」的状态。
      // 只用于预览页，不进产物。
      (function () {
        var q = new URLSearchParams(location.search);
        var list = q.get("click");
        if (!list) return;
        var names = list.split("|");
        var i = 0;
        function step() {
          if (i >= names.length) return;
          var name = names[i++];
          var btns = Array.prototype.slice.call(
            document.querySelectorAll("button")
          );
          var hit = btns.filter(function (b) {
            return (b.textContent || "").trim() === name;
          })[0];
          if (hit) hit.click();
          setTimeout(step, 400);
        }
        setTimeout(step, 1200);
      })();
    </script>
  </body>
</html>
`;

writeFileSync(join(dist, "preview-mobile.html"), html);
console.log("wrote dist/preview-mobile.html ->", script, css);
