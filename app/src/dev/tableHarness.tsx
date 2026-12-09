/**
 * 表格渲染验证台（仅开发用）。
 *
 * 应用是 Tauri 壳，`App.tsx` 一进来就 invoke 后端命令，浏览器里直接开是白屏。
 * 这里只挂一个「刚够渲染 Markdown 表格」的最小编辑器，用来肉眼确认
 * 表格的静止态 / 编辑态样式，以及 Tab、Enter、Esc 的跳格行为。
 *
 * 主题走和真实应用同一条路：只改 `<html data-theme>`，CSS 变量全在 themes.css。
 * 这样验证台里看到的配色就是应用里看到的，不会出现「验证台好看、装进 exe 变样」。
 *
 * 打开：`pnpm dev` 后访问 /table-harness.html?theme=night
 */
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { createRoot } from "react-dom/client";
import { useEffect, useRef, useState } from "react";
import { createMarkdownDecorations } from "../components/markdownDecorations";
import { markdownSmartKeymap } from "../components/markdownInputRules";
import { tableBlockAt } from "../components/tableCommands";
import "../themes.css";
import "../App.css";

const SAMPLE = `# 表格渲染验证

下面这张表应当**始终**是真表格，包括光标进入时。

| 期数 | 类别 | 总数 | 告警 | 正常 | 准确率 | 备注 |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| 一期 | 停驶 | 175 | 13 | 162 | 92.57% | 含 \`人工复核\` |
| 一期 | 抛洒物 | 112 | 3 | 109 | 97.32% | |
| 一期 | 行人 | 45 | 4 | 41 | 91.11% | **重点** |
| 一期 | 非法车辆 | 20 | 0 | 20 | 100.00% | |
| 一期 | 小计 | 353 | 21 | 332 | 94.05% | |

上表之后的一段普通文字，确认表格没有把下文吞进去。

| 单列 |
| --- |
| 只有一列 |

| 空 | 表 |
| --- | --- |
| | |
`;

const THEMES = ["github", "night", "nocturne", "newsprint", "pixyll", "whitey"] as const;

function Harness() {
  const host = useRef<HTMLDivElement>(null);
  const [theme, setTheme] = useState<string>("night");
  const [ctxLog, setCtxLog] = useState("（还没有右键过表格）");

  // 和 App.tsx 一样：主题落到 <html data-theme>
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    if (!host.current) return;
    // 把编辑器的右键回调接到页面上：验证台里没有真正的下拉菜单，
    // 但只要能在这里收到坐标和 inTable，就证明表格的右键没有丢。
    const state = EditorState.create({
      doc: SAMPLE,
      extensions: [
        markdown({ base: markdownLanguage }),
        createMarkdownDecorations({ vaultRoot: "" }),
        EditorView.lineWrapping,
        markdownSmartKeymap,
        EditorView.domEventHandlers({
          contextmenu: (event, view) => {
            const at =
              view.posAtCoords({ x: event.clientX, y: event.clientY }) ??
              view.state.selection.main.from;
            const inTable = tableBlockAt(view.state, at) !== null;
            setCtxLog(
              `右键 (${Math.round(event.clientX)}, ${Math.round(event.clientY)}) · 光标 ${at} · inTable=${inTable}`,
            );
            event.preventDefault();
            return true;
          },
        }),
      ],
    });
    const view = new EditorView({ state, parent: host.current });
    return () => view.destroy();
  }, []);

  return (
    <>
      <div
        style={{
          position: "sticky",
          top: 0,
          zIndex: 1,
          padding: "10px 24px",
          borderBottom: "1px solid var(--border)",
          background: "var(--bg-elevated)",
          color: "var(--text)",
          fontSize: 13,
        }}
      >
        <select value={theme} onChange={(e) => setTheme(e.target.value)}>
          {THEMES.map((t) => (
            <option key={t} value={t}>
              {t}
            </option>
          ))}
        </select>
        <span style={{ marginLeft: 12, color: "var(--text-muted)" }}>
          点任意单元格即可改它；Tab 跳格、Enter 下一行、Esc 放弃
        </span>
        <div style={{ marginTop: 6, color: "var(--text-dim)", fontFamily: "monospace" }}>
          {ctxLog}
        </div>
      </div>
      <div className="markdown-editor" ref={host} />
    </>
  );
}

createRoot(document.getElementById("root")!).render(<Harness />);
