/**
 * Mermaid 图表：按需加载 + 渲染缓存。
 *
 * 三个约束决定了这里怎么写：
 * 1. **不进主包**。mermaid 的产物有 1MB+，主 chunk 已经 848kB。用 `import()` 动态加载，
 *    vite 会把它切成独立 chunk —— 只有文档里真出现 ```mermaid 时才会去取。
 * 2. **不能每次重建都重绘**。装饰器在每次选区变化时都会重建，如果每次 `mermaid.render`
 *    都会闪一下并拖慢光标移动。所以按「源码 + 主题」缓存 SVG 字符串，命中就直接贴。
 * 3. **渲染失败必须退回原文**。语法写错时 Typora 会显示错误信息，我们显示源码块 +
 *    一行错误提示，绝不吞内容。
 */
import { THEMES } from "../themes";

type MermaidApi = {
  initialize: (opts: Record<string, unknown>) => void;
  render: (id: string, code: string) => Promise<{ svg: string }>;
};

let loader: Promise<MermaidApi> | null = null;
let initializedFor: string | null = null;

/** 当前主题属于明还是暗（mermaid 只认 default / dark 两档内置主题） */
export function currentThemeKind(): "light" | "dark" {
  const id = document.documentElement.dataset.theme ?? "github";
  return THEMES.find((t) => t.id === id)?.kind ?? "light";
}

function loadMermaid(): Promise<MermaidApi> {
  if (!loader) {
    loader = import("mermaid").then((mod) => {
      const api = (mod.default ?? mod) as unknown as MermaidApi;
      return api;
    });
  }
  return loader;
}

const cache = new Map<string, string>();
const failed = new Set<string>();
let seq = 0;

export interface MermaidResult {
  svg?: string;
  error?: string;
}

/**
 * 把一段 mermaid 源码渲染成 SVG。
 * 同一个 key（源码+主题）只真正渲染一次；正在渲染中的请求共享同一个 Promise，
 * 避免「一次滚动触发十几个并发 render」把主线程打满。
 */
const inflight = new Map<string, Promise<MermaidResult>>();

export function renderMermaid(code: string, kind = currentThemeKind()): Promise<MermaidResult> {
  const key = `${kind}\u0000${code}`;
  const hit = cache.get(key);
  if (hit) return Promise.resolve({ svg: hit });
  if (failed.has(key)) return Promise.resolve({ error: "语法错误" });
  const running = inflight.get(key);
  if (running) return running;

  const job = (async (): Promise<MermaidResult> => {
    try {
      const api = await loadMermaid();
      if (initializedFor !== kind) {
        api.initialize({
          startOnLoad: false,
          // 只允许内置的 default/dark，自定义主题变量要跟着 7 套主题走会失控
          theme: kind === "dark" ? "dark" : "default",
          securityLevel: "strict",
          fontFamily:
            '"Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif',
          // 图表宽度自适应容器；不设置 flowchart.htmlLabels 会被 CSS 变量覆盖
          flowchart: { htmlLabels: true, useMaxWidth: true },
          sequence: { useMaxWidth: true },
          gantt: { useMaxWidth: true },
        });
        initializedFor = kind;
      }
      seq += 1;
      const id = `mmd-${seq}`;
      const { svg } = await api.render(id, code);
      cache.set(key, svg);
      return { svg };
    } catch (e) {
      // 同一段错语法不要每次都重试（错误信息里带行号，用户改一个字就会变 key）
      failed.add(key);
      const msg = e instanceof Error ? e.message : String(e);
      return { error: msg.split("\n")[0] || "渲染失败" };
    } finally {
      inflight.delete(key);
    }
  })();
  inflight.set(key, job);
  return job;
}

/** 主题切换后清缓存（颜色是渲染进 SVG 的，不重绘会一直是旧主题的配色） */
export function clearMermaidCache(): void {
  cache.clear();
  failed.clear();
  initializedFor = null;
}

/**
 * 同步查缓存：命中就直接给 SVG，让 widget 在 toDOM 里一次画出来，
 * 不必先插一个「渲染中」占位再等异步回来（后者会让整段文字跳一下）。
 */
export function peekMermaid(code: string, kind = currentThemeKind()): MermaidResult | null {
  const key = `${kind}\u0000${code}`;
  const svg = cache.get(key);
  if (svg) return { svg };
  if (failed.has(key)) return { error: "语法错误" };
  return null;
}
