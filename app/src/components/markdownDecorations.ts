//! (前端) R2 Typora 式渐进融合渲染 —— CodeMirror 6 装饰器实现。
//!
//! 为什么需要这个文件：`@codemirror/lang-markdown` 只提供语法树与高亮，
//! **不会**生成 `HyperMD-*` / `cm-formatting-*` 这类块级类名（那些是 CodeMirror 5 生态的约定）。
//! 因此必须在视图层用 `Decoration` 自己按语法树给行和标记挂类，才能实现「类 Typora」观感。
//!
//! 设计原则（对齐需求 R2「装饰器渐进融合，不做 AST 全量重渲染」）：
//! - **块级**（标题字号、引用左边线、代码块底色、表格等宽、任务清单）用 `Decoration.line` 挂类，纯样式零开销。
//! - **标记符**（`#`、`**`、`-`、`` ` ``、`>` 等）在光标**不在**的行用 `Decoration.replace` 整段抹掉，
//!   连字符宽度都不占——这才是 Typora 的观感；光标进入该行时恢复原文以便精确编辑。
//! - **任务勾选框**用 `Decoration.replace` 换成可点击 widget，并把被替换区间注册为 atomic，
//!   避免方向键停在不可见字符上。
//! - **数学公式** `$...$` / `$$...$$` 与 **图片** `![alt](src)` 由 lezer markdown 不产出节点，
//!   这里用文本扫描补充（跳过代码块/行内代码区域），同样遵循「光标所在行显示原文」。

import { foldEffect, foldedRanges, syntaxTree, unfoldEffect } from "@codemirror/language";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  ViewPlugin,
  type ViewUpdate,
  WidgetType,
} from "@codemirror/view";
import { EditorSelection, RangeSetBuilder, StateEffect, StateField, type EditorState, type Extension } from "@codemirror/state";
import { convertFileSrc } from "@tauri-apps/api/core";
import katex from "katex";
import { copyToClipboard } from "../lib/clipboard";
import { openLangMenu } from "../lib/codelang";
import { openLightbox } from "../lib/lightbox";
import { clearMermaidCache, currentThemeKind, peekMermaid, renderMermaid } from "../lib/mermaid";
import { TableWidget, parseRow, type RowData } from "./tableWidget";

/**
 * 主题切换后由外部派发一次，强制重建装饰。
 *
 * 为什么需要：装饰只在「文档变化 / 选区变化 / 视口变化」时重建，
 * 而切主题这三件事一件都没发生 —— 图表 SVG 会把旧主题的颜色一直留在屏幕上。
 */
export const refreshMarkdownDecorations = StateEffect.define<null>();

/**
 * 标记符节点名 -> 非编辑状态下整段抹掉（连宽度都不占）。
 * 这是 Typora 观感的关键：`# 标题` 看起来就是「标题」，`**粗**` 就是「粗」。
 */
const HIDE_NODES = new Set([
  "HeaderMark",
  "QuoteMark",
  "ListMark",
  "EmphasisMark",
  "StrikethroughMark",
  "CodeMark",
  "LinkMark",
  "LinkTitle",
]);

/**
 * 保留但变淡的节点。
 * `URL` 不能抹掉：链接文字与地址都在时，抹掉地址会让用户不知道链接指向哪里；
 * `TableDelimiter` 抹掉会让表格失去栅格感。
 */
const DIM_NODES = new Set(["URL", "TableDelimiter"]);

const headingLevels: Record<string, number> = {
  ATXHeading1: 1,
  ATXHeading2: 2,
  ATXHeading3: 3,
  ATXHeading4: 4,
  ATXHeading5: 5,
  ATXHeading6: 6,
  SetextHeading1: 1,
  SetextHeading2: 2,
};

/** 这些节点覆盖的区间不参与数学公式/图片扫描（代码里的 `$` 不是公式） */
const CODE_NODES = new Set(["FencedCode", "CodeBlock", "InlineCode"]);

export interface DecorationOptions {
  /** 笔记库根目录的绝对路径；用于把 Markdown 里的相对图片路径解析成可加载 URL */
  vaultRoot?: string | null;
  /**
   * 当前笔记相对库根的路径（例如 `周报/50周.md`）。
   *
   * 图片现在跟笔记一起存放（`周报/50周.assets/xxx.png`），正文里写的是
   * **相对笔记目录**的路径，所以解析基准是这篇笔记所在的文件夹，而不是库根。
   * 不传则退回库根（历史 `./attachments/...` 的写法仍然正确）。
   */
  notePath?: string | null;
  /** 点击 `[[wiki-link]]` 时回调目标名（R8 双链跳转） */
  onWikiLink?: (target: string) => void;
}

/** 可点击的 `[[wiki-link]]`（R8） */
class WikiLinkWidget extends WidgetType {
  constructor(
    readonly target: string,
    readonly alias: string,
    readonly onClick: ((target: string) => void) | undefined,
  ) {
    super();
  }

  eq(other: WikiLinkWidget): boolean {
    return other.target === this.target && other.alias === this.alias;
  }

  toDOM(): HTMLElement {
    const el = document.createElement("span");
    el.className = "cm-md-wikilink";
    el.textContent = this.alias || this.target;
    el.title = `[[${this.target}]]`;
    el.addEventListener("mousedown", (e) => {
      // 用 mousedown 抢在编辑器选区处理之前，避免点击变成定位光标
      e.preventDefault();
      e.stopPropagation();
    });
    el.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      this.onClick?.(this.target);
    });
    return el;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/**
 * 标题前的折叠箭头（替代原来的 `#`）。
 *
 * 为什么要它：标题是长文档的骨架，写完几十节后想「只留标题扫一遍」是常态操作，
 * Typora 用悬浮箭头做这件事。这里把 `#` 的位置直接换成箭头——
 * 不额外占位、不打断缩进，光标移到标题行也不会突然跳出一个井号。
 */
class FoldArrowWidget extends WidgetType {
  constructor(
    readonly foldFrom: number,
    readonly foldTo: number,
    readonly collapsed: boolean,
  ) {
    super();
  }

  eq(other: FoldArrowWidget): boolean {
    return (
      other.foldFrom === this.foldFrom &&
      other.foldTo === this.foldTo &&
      other.collapsed === this.collapsed
    );
  }

  toDOM(view: EditorView): HTMLElement {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = this.collapsed ? "cm-md-foldarrow cm-md-foldarrow-closed" : "cm-md-foldarrow";
    // 不写 ▾/▸ 字符：这两个字形在部分系统字体里缺失，会渲染成实心方块（
    // 在本机 headless 渲染里已经复现）。改用纯 CSS 画的三角形，与字体无关。
    btn.title = this.collapsed ? "展开本节" : "折叠本节";
    btn.setAttribute("aria-label", btn.title);
    btn.setAttribute("aria-expanded", String(!this.collapsed));
    btn.addEventListener("mousedown", (e) => {
      // 不拦的话点击会先把光标塞进标题行，block 装饰立刻重建、按钮被替换掉
      e.preventDefault();
      e.stopPropagation();
    });
    btn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const effect = this.collapsed ? unfoldEffect : foldEffect;
      view.dispatch({ effects: effect.of({ from: this.foldFrom, to: this.foldTo }) });
    });
    return btn;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/** 可点击的任务勾选框 */
class CheckboxWidget extends WidgetType {
  constructor(
    readonly checked: boolean,
    readonly from: number,
    readonly to: number,
  ) {
    super();
  }

  eq(other: CheckboxWidget): boolean {
    return other.checked === this.checked && other.from === this.from && other.to === this.to;
  }

  toDOM(view: EditorView): HTMLElement {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = this.checked;
    box.className = "cm-md-task-checkbox";
    box.addEventListener("click", (e) => {
      e.preventDefault();
      // TaskMarker 形如 `[ ]` / `[x]`（3 字符），改中间那个字符即可切换状态
      const insert = this.checked ? " " : "x";
      view.dispatch({
        changes: { from: this.from + 1, to: this.from + 2, insert },
      });
    });
    return box;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/** 无序列表的圆点（替代 `-` / `*` / `+`，Typora 观感） */
class BulletWidget extends WidgetType {
  eq(): boolean {
    return true;
  }

  toDOM(): HTMLElement {
    const el = document.createElement("span");
    el.className = "cm-md-bullet";
    el.textContent = "•";
    return el;
  }
}

/** 数学公式渲染（KaTeX） */
class MathWidget extends WidgetType {
  constructor(
    readonly tex: string,
    readonly display: boolean,
  ) {
    super();
  }

  eq(other: MathWidget): boolean {
    return other.tex === this.tex && other.display === this.display;
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement(this.display ? "div" : "span");
    wrap.className = this.display ? "cm-md-math cm-md-math-block" : "cm-md-math";
    try {
      wrap.innerHTML = katex.renderToString(this.tex, {
        displayMode: this.display,
        throwOnError: false,
        strict: false,
        trust: false,
      });
    } catch {
      // 渲染失败就退回原文，绝不吞掉用户内容
      wrap.textContent = this.display ? `$$${this.tex}$$` : `$${this.tex}$`;
    }
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/** 图片预览 */
class ImageWidget extends WidgetType {
  constructor(
    readonly src: string,
    readonly alt: string,
  ) {
    super();
  }

  eq(other: ImageWidget): boolean {
    return other.src === this.src && other.alt === this.alt;
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement("span");
    wrap.className = "cm-md-image";
    const img = document.createElement("img");
    img.src = this.src;
    img.alt = this.alt;
    img.loading = "lazy";
    img.title = "点击放大";
    // 加载失败时降级为文字，避免出现破图
    img.addEventListener("error", () => {
      wrap.textContent = `🖼 ${this.alt || this.src}`;
    });
    // 点击放大：图片常常是截图，正文列宽里根本看不清小字
    wrap.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    wrap.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      openLightbox("img", this.src, this.alt);
    });
    wrap.appendChild(img);
    if (this.alt) {
      const cap = document.createElement("span");
      cap.className = "cm-md-image-alt";
      cap.textContent = this.alt;
      wrap.appendChild(cap);
    }
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/**
 * 代码块顶栏：替代原来的 ```lang 围栏行。
 *
 * 为什么要有它：Typora 把围栏行整行抹掉，看是好看，但「这段是什么语言」
 * 和「把这段代码复制走」两件事就没入口了。顶栏把这两件事补回来，
 * 又不占正文行数（它顶替的正是被抹掉的围栏行）。
 */
class CodeFenceWidget extends WidgetType {
  constructor(
    readonly lang: string,
    readonly code: string,
    readonly blockFrom: number,
    readonly blockTo: number,
    readonly collapsed: boolean,
    /** 围栏行区间（只含 ``` 这一行），改语言时整行重写 */
    readonly fenceFrom: number,
    readonly fenceTo: number,
  ) {
    super();
  }

  eq(other: CodeFenceWidget): boolean {
    return (
      other.lang === this.lang &&
      other.code === this.code &&
      other.blockFrom === this.blockFrom &&
      other.blockTo === this.blockTo &&
      other.collapsed === this.collapsed &&
      other.fenceFrom === this.fenceFrom &&
      other.fenceTo === this.fenceTo
    );
  }

  toDOM(view: EditorView): HTMLElement {
    // 用行内元素而不是 <div>：块级元素塞进一行里会被 CodeMirror 前后各加一个匿名行盒
    // strut，一行被撑到 70px，之前只能靠 `line-height: 0` 硬压 —— 而那个 hack 会让
    // 「未编辑」与「编辑中」两种状态的块高度相差约 20px，点击坐标按旧布局算完再重排，
    // 光标就落到相邻行上，用户体感就是「点一下没反应/点错行」。
    // 行内 flex 不产生额外行盒，行高恒定，坐标不再漂移。
    const bar = document.createElement("span");
    bar.className = "cm-md-codebar";

    // 语言标签做成按钮：点一下换语言，不用回头去找 ``` 那行改。
    // 用 span 而不是 button 会影响可达性，button 更规范；样式上按文字按钮处理。
    const label = document.createElement("button");
    label.type = "button";
    label.className = "cm-md-codelang";
    label.textContent = this.lang || "纯文本";
    label.title = "点击切换语言（会影响语法高亮与图表渲染）";
    label.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    label.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      openLangMenu(label, this.lang, (lang) => {
        const line = view.state.doc.lineAt(this.fenceFrom);
        const text = view.state.doc.sliceString(line.from, line.to);
        // 保留原来的围栏字符（``` 还是 ~~~）与缩进，只换语言名
        const matched = /^(\s*(?:`{3,}|~{3,}))\s*[\w+#-]*/.exec(text);
        const prefix = matched ? matched[1] : "```";
        const next = lang === "text" ? prefix : `${prefix}${lang}`;
        // 不指定选区：改的只是围栏行的语言名，CodeMirror 会按文本变更映射原光标位置。
        // 强行把光标挪进代码块反而会让整块退回源码态（块内任何位置都算「正在编辑」）。
        view.dispatch({ changes: { from: line.from, to: line.to, insert: next } });
      });
    });
    bar.appendChild(label);

    const spacer = document.createElement("span");
    spacer.className = "cm-md-codebar-spacer";
    bar.appendChild(spacer);

    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "cm-md-codebtn";
    copy.textContent = "复制";
    copy.title = "复制整段代码";
    // mousedown 必须拦：否则点击先把光标塞进代码块，顶栏立刻被替换回原文
    copy.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    copy.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      void copyToClipboard(this.code).then((ok) => {
        copy.textContent = ok ? "已复制" : "复制失败";
        setTimeout(() => {
          copy.textContent = "复制";
        }, 1200);
      });
    });
    bar.appendChild(copy);

    const fold = document.createElement("button");
    fold.type = "button";
    fold.className = "cm-md-codebtn";
    // 折叠后顶栏仍然可见（它自己就是被折叠区域之外的锚），所以按钮能当展开用
    fold.textContent = this.collapsed ? "展开" : "折叠";
    fold.title = this.collapsed ? "展开代码块" : "折叠代码块（Ctrl+Shift+[）";
    fold.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    fold.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (this.collapsed) {
        view.dispatch({ effects: unfoldEffect.of({ from: this.blockFrom, to: this.blockTo }) });
        return;
      }
      // 折叠范围从「正文第一行行首」开始（构造时已算好存进 blockFrom）：
      // 如果从围栏行末开始，CodeMirror 会把折叠占位画在围栏行末尾，
      // 正好把顶栏这个替换装饰顶掉 —— 结果是折叠后顶栏消失、再也点不到展开。
      view.dispatch({
        effects: foldEffect.of({ from: this.blockFrom, to: this.blockTo }),
      });
    });
    bar.appendChild(fold);

    // 删除整个代码块（Typora 的 Delete Code Block）。
    // 没有这个按钮时，想删块得先把光标挪进块里（块就退回源码态）、再全选删掉，
    // 而块一动就退回源码态这件事本身是用户看不见的，所以很多人找不到入口。
    const del = document.createElement("button");
    del.type = "button";
    del.className = "cm-md-codebtn cm-md-codebtn-danger";
    del.textContent = "删除";
    del.title = "删除整个代码块";
    del.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
    });
    del.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const doc = view.state.doc;
      // 连同围栏行一起删；结束时把后面那行首的换行也吃掉，避免留下空行
      let from = this.fenceFrom;
      let to = this.fenceTo;
      if (to < doc.length) to += 1;
      else if (from > 0) from -= 1;
      view.dispatch({
        changes: { from, to, insert: "" },
        selection: EditorSelection.cursor(Math.min(from, doc.length)),
      });
      view.focus();
    });
    bar.appendChild(del);

    // 点顶栏空白处 = 把光标放进代码正文第一行。
    // 默认行为会把光标塞进围栏行，那一行一露出原文，整块就往下窜 27px，
    // 看起来像「点了一下画面抖了、光标还没进去」。语言名/复制/折叠三个按钮
    // 自己 stopPropagation，不受影响。
    bar.addEventListener("mousedown", (e) => {
      e.preventDefault();
      e.stopPropagation();
      view.dispatch({ selection: EditorSelection.cursor(this.blockFrom) });
      view.focus();
    });

    return bar;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/**
 * 表格单元格的行内 Markdown 渲染。
 *
 * 为什么需要：表格里最常用的就是 `**重点**`、`` `参数` ``、`[链接](url)`。
 * 如果把单元格当纯文本，用户会看到一堆星号和反引号，表格立刻变成「源码墙」；
 * 而单元格里的内容又不可能提供光标（整块是 widget），所以必须在这里自己渲染。
 *
 * 顺序讲究：先转义 HTML，再按「代码 → 粗斜体 → 删除线 → 链接」替换，
 * 每一步都把已生成的标签用占位符护起来，避免 `**a `b` c**` 这类嵌套被后一步打坏。
 * 不用 innerHTML 直接拼接用户文本：先 escapeHtml，再拼自己生成的标签。
 */
function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function renderInline(text: string): string {
  const saved: string[] = [];
  const hold = (html: string) => {
    saved.push(html);
    return `\u0000${saved.length - 1}\u0000`;
  };

  let s = escapeHtml(text);

  // 行内代码优先：里面的字符不再参与后续替换
  s = s.replace(/`([^`]+)`/g, (_m, code: string) => hold(`<code>${code}</code>`));
  // 链接：只认 [文字](地址)，地址做一次属性转义
  s = s.replace(
    /\[([^\]]+)\]\(([^)\s]+)\)/g,
    (_m, label: string, href: string) =>
      hold(`<a href="${href.replace(/"/g, "%22")}" target="_blank" rel="noreferrer">${label}</a>`),
  );
  s = s.replace(/\*\*([^*]+)\*\*/g, (_m, t: string) => hold(`<strong>${t}</strong>`));
  s = s.replace(/(^|[^*])\*([^*\n]+)\*/g, (_m, pre: string, t: string) => pre + hold(`<em>${t}</em>`));
  s = s.replace(/~~([^~]+)~~/g, (_m, t: string) => hold(`<del>${t}</del>`));

  // 还原占位符；占位符里可能又套了占位符，最多回填 3 轮
  for (let i = 0; i < 3 && s.includes("\u0000"); i += 1) {
    s = s.replace(/\u0000(\d+)\u0000/g, (_m, idx: string) => saved[Number(idx)] ?? "");
  }
  return s;
}

/**
 * 把表格每行补到同一列数。
 *
 * `<table>` 里缺格会让整行错位，所以短的补空单元格、长的截断。
 * 补出来的格子 `from === to === 行尾`，写回时在行尾插入 ` |`，
 * 效果等同「在最后一列后面补一格」。
 */
export function padRows(rows: RowData[], lastLineText: string): void {
  const cols = rows[0]?.cells.length ?? 0;
  if (!cols) return;
  for (const row of rows) {
    const lineEnd = row.cells.length
      ? row.cells[row.cells.length - 1].to
      : // 极端情况：这行一个格子都没解析出来，退到整行末尾
        (row.cells[0]?.from ?? 0);
    while (row.cells.length < cols) {
      row.cells.push({ from: lineEnd, to: lineEnd, raw: "" });
    }    if (row.cells.length > cols) row.cells.length = cols;
  }
  void lastLineText;
}

/** 正在渲染中的图表占位（尺寸稳定，避免渲染完成后整篇文字跳动） */
class MermaidWidget extends WidgetType {
  constructor(
    readonly code: string,
    readonly kind: "light" | "dark",
  ) {
    super();
  }

  eq(other: MermaidWidget): boolean {
    return other.code === this.code && other.kind === this.kind;
  }

  toDOM(): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = "cm-md-mermaid";

    // 图表放大：把当前这张 SVG 原样搬进灯箱，矢量缩放不糊。
    // 用闭包变量记最近一次渲染结果——渲染是异步的，按钮创建时还没有 svg。
    let latestSvg = "";
    const zoomHint = document.createElement("button");
    zoomHint.type = "button";
    zoomHint.className = "cm-md-zoombtn";
    zoomHint.textContent = "⤢";
    zoomHint.title = "放大查看";
    zoomHint.addEventListener("mousedown", (e) => {
      // 不拦的话点击会把光标塞进围栏行，整块退回源码，按钮直接消失
      e.preventDefault();
      e.stopPropagation();
    });
    zoomHint.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (latestSvg) openLightbox("svg", latestSvg);
    });

    // 缓存命中就一次画好，不闪占位
    const peeked = peekMermaid(this.code, this.kind);
    if (peeked?.svg) {
      latestSvg = peeked.svg;
      wrap.innerHTML = peeked.svg;
      // 直接点图也能放大：比去找小按钮快
      wrap.addEventListener("click", () => openLightbox("svg", latestSvg));
      wrap.appendChild(zoomHint);
      return wrap;
    }
    if (peeked?.error) {
      wrap.classList.add("cm-md-mermaid-error");
      wrap.textContent = `⚠ 图表语法错误：${peeked.error}`;
      return wrap;
    }

    wrap.textContent = "图表渲染中…";
    wrap.classList.add("cm-md-mermaid-pending");
    void renderMermaid(this.code, this.kind).then((res) => {
      // 节点可能已经被 CodeMirror 回收（滚动出视口），此时静默丢弃即可
      if (!wrap.isConnected) return;
      wrap.classList.remove("cm-md-mermaid-pending");
      if (res.svg) {
        latestSvg = res.svg;
        wrap.innerHTML = res.svg;
        wrap.addEventListener("click", () => openLightbox("svg", latestSvg));
        wrap.appendChild(zoomHint);
      } else {
        wrap.classList.add("cm-md-mermaid-error");
        wrap.textContent = `⚠ 图表语法错误：${res.error ?? "未知错误"}`;
      }
    });
    return wrap;
  }

  ignoreEvent(): boolean {
    return false;
  }
}

/** 判断区间是否与任一激活行相交（用于「光标所在行恢复标记符」） */
function overlaps(from: number, to: number, ranges: readonly { from: number; to: number }[]): boolean {
  for (const r of ranges) {
    if (from <= r.to && to >= r.from) return true;
  }
  return false;
}

/** 把 Markdown 里的图片地址解析为浏览器可加载的 URL */
function resolveImageSrc(
  raw: string,
  vaultRoot?: string | null,
  notePath?: string | null,
): string | null {
  const src = raw.trim();
  if (!src) return null;
  if (/^(https?:)?\/\//i.test(src) || src.startsWith("data:")) return src;
  if (!vaultRoot) return null;
  const normalized = src.replace(/^\.\//, "").replace(/\\/g, "/");
  const base = noteDirOf(vaultRoot, notePath);
  const absolute = /^[A-Za-z]:\//.test(normalized) || normalized.startsWith("/")
    ? normalized
    : `${base}/${normalized}`;
  try {
    return convertFileSrc(absolute);
  } catch {
    return null;
  }
}

/**
 * 图片路径的解析基准：这篇笔记所在的文件夹。
 *
 * 图片与笔记同目录（`周报/50周.md` + `周报/50周.assets/`），所以 `./50周.assets/a.png`
 * 只有相对「周报」才成立。早期笔记里的 `./attachments/a.png` 是相对库根写的，
 * 两者不能同时用一个基准——这也是为什么需要显式的 `notePath`。
 */
function noteDirOf(vaultRoot: string, notePath?: string | null): string {
  const root = vaultRoot.replace(/\\/g, "/").replace(/\/+$/, "");
  if (!notePath) return root;
  const rel = notePath.replace(/\\/g, "/");
  const slash = rel.lastIndexOf("/");
  return slash < 0 ? root : `${root}/${rel.slice(0, slash)}`;
}

interface Built {
  decorations: DecorationSet;
  atomic: DecorationSet;
}

function buildDecorations(state: EditorState, opts: DecorationOptions): Built {
  const tree = syntaxTree(state);

  // 当前光标/选区覆盖的行：这些行上的标记符要恢复可见，方便精确编辑。
  //
  // 为什么要遍历选区中间的每一行：用户「选中整段再改写」时，选区首尾两行恢复原文、
  // 中间几十行却还渲染成标题/隐藏星号，看起来像一半源码一半成品，非常割裂。
  // 但行数多时逐行 push 会拖慢每次按键，因此设上限：超过 200 行的选区
  // 只标首尾（此时用户也不会去逐字核对中间行的标记符）。
  const MAX_ACTIVE_LINES = 200;
  const activeLines: { from: number; to: number }[] = [];
  for (const range of state.selection.ranges) {
    const startLine = state.doc.lineAt(range.from);
    activeLines.push({ from: startLine.from, to: startLine.to });
    if (range.to > range.from) {
      const endLine = state.doc.lineAt(range.to);
      const span = endLine.number - startLine.number;
      if (span > MAX_ACTIVE_LINES) {
        activeLines.push({ from: endLine.from, to: endLine.to });
      } else {
        for (let n = startLine.number + 1; n <= endLine.number; n++) {
          const line = state.doc.line(n);
          activeLines.push({ from: line.from, to: line.to });
        }
      }
    }
  }

  /** 给区间内每一行追加行级类名 */
  const lineClasses = new Map<number, string[]>();
  const addLineClass = (from: number, cls: string) => {
    const line = state.doc.lineAt(from);
    lineClasses.set(line.from, [...(lineClasses.get(line.from) ?? []), cls]);
  };
  const addBlockClass = (from: number, to: number, cls: string) => {
    let pos = from;
    for (;;) {
      const line = state.doc.lineAt(pos);
      addLineClass(line.from, cls);
      if (line.to >= to || line.to >= state.doc.length) break;
      pos = line.to + 1;
    }
  };

  const marks: { from: number; to: number; cls: string }[] = [];
  const replaces: {
    from: number;
    to: number;
    widget: WidgetType | null;
    block: boolean;
  }[] = [];
  const codeRanges: { from: number; to: number }[] = [];
  /**
   * 已经被「代码块顶栏」整行替换掉的围栏行。
   *
   * 为什么要记：围栏行里的 ``` 在语法树里是 `CodeMark` 节点，会再被 HIDE_NODES
   * 打上一个 replace 装饰，和顶栏的 replace 区间（同一行前 3 个字符）**互相嵌套**。
   * 嵌套的 replace 装饰让 CodeMirror 干脆不渲染这一行的内容 —— 现象就是
   * 「点折叠后顶栏整块消失，再也点不到展开」。
   */
  const codeBarLines = new Set<number>();

  // ---- 标题折叠：先算出每个标题「本节」的范围 ----
  //
  // 为什么先扫一遍再进主循环：主循环是前序遍历，走到 `HeaderMark` 时还不知道
  // 这一节到哪里结束。范围的定义是「本标题行末 → 下一个同级或更高级标题的行首」，
  // 先把所有标题按文档顺序收齐，再线性扫一遍就能 O(n) 算出全部范围。
  const headings: { level: number; lineFrom: number; lineTo: number }[] = [];
  tree.iterate({
    enter: (node) => {
      const level = headingLevels[node.name];
      if (!level) return;
      // Setext 标题（=== / ---）没有行首标记可挂箭头，只收 ATX 的
      if (!node.name.startsWith("ATXHeading")) return;
      const line = state.doc.lineAt(node.from);
      headings.push({ level, lineFrom: line.from, lineTo: line.to });
    },
  });
  const headingSections = new Map<number, { foldFrom: number; foldTo: number; collapsed: boolean }>();
  const folded = foldedRanges(state);
  const foldedStarts: number[] = [];
  for (let it = folded.iter(); it.value; it.next()) foldedStarts.push(it.from);
  for (let i = 0; i < headings.length; i++) {
    const cur = headings[i];
    let end = state.doc.length;
    for (let j = i + 1; j < headings.length; j++) {
      if (headings[j].level <= cur.level) {
        end = headings[j].lineFrom - 1;
        break;
      }
    }
    // 空节（标题下面直接就是下一个标题）没有可折的东西，不挂箭头
    if (end <= cur.lineTo) continue;
    headingSections.set(cur.lineFrom, {
      foldFrom: cur.lineTo,
      foldTo: Math.max(cur.lineTo, end),
      // 折叠区间是从「标题行末」开始的，用起点判断这一节是否已折叠
      collapsed: foldedStarts.some((f) => Math.abs(f - cur.lineTo) <= 1),
    });
  }

  tree.iterate({
    enter: (node) => {
      const name = node.name;

      if (CODE_NODES.has(name)) {
        codeRanges.push({ from: node.from, to: node.to });
      }

      // ---- 块级行装饰 ----
      const level = headingLevels[name];
      if (level) {
        addLineClass(node.from, "cm-md-heading");
        addLineClass(node.from, `cm-md-h${level}`);
        return;
      }
      switch (name) {
        case "Blockquote":
          addBlockClass(node.from, node.to, "cm-md-quote");
          return;
        case "FencedCode":
        case "CodeBlock": {
          const first = state.doc.lineAt(node.from);
          const last = state.doc.lineAt(node.to);
          // 语言名只在围栏行上取；缩进代码块（CodeBlock）没有围栏，一律当纯代码
          const fenceText = name === "FencedCode" ? state.doc.sliceString(first.from, first.to) : "";
          const langMatch = /^\s*(?:```+|~~~+)\s*([\w+#-]+)/.exec(fenceText);
          const lang = langMatch?.[1] ?? "";
          // 代码正文：跳过起始围栏行与收尾围栏行
          const bodyFrom = Math.min(first.to + 1, state.doc.length);
          const hasClosing =
            name === "FencedCode" && /^\s*(?:```+|~~~+)\s*$/.test(state.doc.sliceString(last.from, last.to));
          const bodyTo = hasClosing ? last.from : last.to;
          const codeBody =
            bodyTo > bodyFrom ? state.doc.sliceString(bodyFrom, bodyTo).replace(/\n$/, "") : "";

          // 光标判断必须按「行」而不是按「整块」：
          // 以前光标一进代码块就整块回退成原文，收尾围栏行从 0 高变回 27 高，
          // 于是点进代码块正文的瞬间整篇内容往下跳 30 多像素 —— 点击虽然落在对的
          // 位置，重排后看起来就像「点了一下没反应 / 点到隔壁行」。
          // 现在只有光标真正停在围栏行上才露出那一行，正文里点击完全不改变布局。
          const firstActive = overlaps(first.from, first.to, activeLines);
          const lastActive = overlaps(last.from, last.to, activeLines);

          // 图表整段换成 SVG 的工作交给 buildMermaidBlocks（StateField），
          // 这里不能插手：跨行整块替换由 ViewPlugin 提供会被 CodeMirror 直接判错。
          if (lang.toLowerCase() === "mermaid") return;

          addBlockClass(node.from, node.to, "cm-md-code");

          // 缩进式代码块（行首 4 空格）没有围栏行可顶替 —— 若也塞顶栏，
          // 就会把用户第一行真正的代码盖掉。这类块只保留底色，不加入口。
          if (name === "CodeBlock") return;

          // 起始围栏行：光标不在这一行时换成「语言 + 复制 + 折叠」顶栏；
          // 光标停在它上面则保留原文，方便改语言名或删掉这个代码块。
          if (first.to > first.from && !firstActive) {
            addLineClass(first.from, "cm-md-codebar-line");
            codeBarLines.add(first.from);
            // 折叠起点取正文第一行行首：折叠范围若含围栏行，折叠标记会覆盖顶栏 widget
            const foldStart = Math.min(first.to + 1, node.to);
            replaces.push({
              from: first.from,
              to: first.to,
              widget: new CodeFenceWidget(
                lang,
                codeBody,
                foldStart,
                node.to,
                foldedStarts.some((f) => Math.abs(f - foldStart) <= 1),
                first.from,
                first.to,
              ),
              block: false,
            });
          }
          // 收尾围栏整行抹掉（Typora 里这行就是不存在的）；同样只有光标落上去才露出
          if (hasClosing && last.to > last.from && !lastActive) {
            addLineClass(last.from, "cm-md-fence-line");
            codeBarLines.add(last.from);
            replaces.push({ from: last.from, to: last.to, widget: null, block: false });
          }
          return;
        }
        case "Table":
          addBlockClass(node.from, node.to, "cm-md-table");
          return;
        case "TableHeader":
          addLineClass(node.from, "cm-md-table-header");
          return;
        case "HorizontalRule":
          addLineClass(node.from, "cm-md-hr");
          return;
        case "Task":
          addLineClass(node.from, "cm-md-task");
          return;
        case "TaskMarker": {
          const raw = state.doc.sliceString(node.from, node.to);
          const checked = /[xX]/.test(raw);
          addLineClass(node.from, checked ? "cm-md-task-done" : "cm-md-task-todo");
          replaces.push({
            from: node.from,
            to: node.to,
            widget: new CheckboxWidget(checked, node.from, node.to),
            block: false,
          });
          return;
        }
        default:
          break;
      }

      // ---- 列表标记：无序项换成圆点，有序项保留数字但变淡 ----
      if (name === "ListMark") {
        const raw = state.doc.sliceString(node.from, node.to);
        const line = state.doc.lineAt(node.from);
        if (overlaps(line.from, line.to, activeLines)) {
          marks.push({ from: node.from, to: node.to, cls: "cm-md-mark-active" });
        } else if (/^[-*+]$/.test(raw)) {
          // 任务项（`- [ ] 待办`）已经有勾选框了，再画圆点就成了「• ☐」，
          // Typora 里任务项不带项目符号，这里只把短横线抹掉。
          const lineText = state.doc.sliceString(line.from, line.to);
          if (/^\s*[-*+]\s+\[[ xX]\]/.test(lineText)) {
            replaces.push({ from: node.from, to: node.to, widget: null, block: false });
          } else {
            // `-` / `*` / `+` 一律渲染成圆点，保持 Typora 的列表观感
            replaces.push({
              from: node.from,
              to: node.to,
              widget: new BulletWidget(),
              block: false,
            });
          }
        } else {
          marks.push({ from: node.from, to: node.to, cls: "cm-md-mark" });
        }
        return;
      }

      // ---- 标记符：不编辑时整段抹掉，编辑该行时恢复 ----
      if (HIDE_NODES.has(name)) {
        const line = state.doc.lineAt(node.from);
        // 围栏行已整行交给顶栏 widget 处理：再叠一层 replace 会嵌套，整行渲染成空
        if (codeBarLines.has(line.from)) return;
        if (overlaps(line.from, line.to, activeLines)) {
          marks.push({ from: node.from, to: node.to, cls: "cm-md-mark-active" });
        } else {
          // 连标记符后面的空格一起吞掉，否则标题会顶出一个空格缩进
          let end = node.to;
          while (end < state.doc.length) {
            const ch = state.doc.sliceString(end, end + 1);
            if (ch !== " " && ch !== "\t") break;
            end += 1;
          }
          // 标题的 `#` 换成折叠箭头：位置本来就要被抹掉，拿来放箭头不额外占位。
          // 正文标题（无子内容）没有可折叠范围，就还是纯抹掉。
          const section = name === "HeaderMark" ? headingSections.get(line.from) : undefined;
          replaces.push({
            from: node.from,
            to: end,
            widget: section
              ? new FoldArrowWidget(section.foldFrom, section.foldTo, section.collapsed)
              : null,
            block: false,
          });
        }
        return;
      }
      if (DIM_NODES.has(name)) {
        const line = state.doc.lineAt(node.from);
        const isActive = overlaps(line.from, line.to, activeLines);
        marks.push({
          from: node.from,
          to: node.to,
          cls: isActive ? "cm-md-mark-active" : "cm-md-mark",
        });
      }
    },
  });

  // ---- 数学公式：$$...$$（可跨行）与 $...$（行内） ----
  // 文本扫描是 O(n)，超大文档下为保住输入延迟直接跳过（语法高亮仍由 lezer 增量解析）
  const MAX_SCAN = 300_000;
  const text = state.doc.length <= MAX_SCAN ? state.doc.toString() : "";
  const inCode = (from: number, to: number) => overlaps(from, to, codeRanges);

  // 块级公式优先，占用的区间不再参与行内匹配
  const claimed: { from: number; to: number }[] = [];
  const blockMath = /\$\$([\s\S]+?)\$\$/g;
  let m: RegExpExecArray | null;
  while ((m = blockMath.exec(text)) !== null) {
    const from = m.index;
    const to = from + m[0].length;
    const startLine = state.doc.lineAt(from);
    const endLine = state.doc.lineAt(to);
    // 只把「整行独自成块」的 $$ 当作块级公式，避免误伤行内 `a $$ b $$ c`
    const standaloneStart = text.slice(startLine.from, from).trim() === "";
    const standaloneEnd = text.slice(to, endLine.to).trim() === "";
    if (!standaloneStart || !standaloneEnd) continue;
    if (inCode(from, to)) continue;
    if (overlaps(startLine.from, endLine.to, activeLines)) continue; // 正在编辑 → 显示原文
    // 块级公式必须由 StateField 提供（见 buildBlockWidgets）：
    // ViewPlugin 里放 block 装饰会抛
    // `RangeError: Block decorations may not be specified via plugins`，
    // 而且一抛就是整个装饰器失效 —— 正文里出现一个 $$...$$ 块，
    // 标题样式、代码块、图片预览会全部跟着没掉。
    // 这里只登记占用区间，免得行内 `$...$` 规则又把同一段文本吃掉一遍。
    claimed.push({ from, to });
  }

  // 行内公式 $...$（不跨行、避免匹配 $$）
  const inlineMath = /(?<![\\$])\$(?!\$)([^$\n]+?)\$(?!\$)/g;
  while ((m = inlineMath.exec(text)) !== null) {
    const from = m.index;
    const to = from + m[0].length;
    if (inCode(from, to)) continue;
    if (overlaps(from, to, claimed)) continue;
    const line = state.doc.lineAt(from);
    if (overlaps(line.from, line.to, activeLines)) continue;
    replaces.push({
      from,
      to,
      widget: new MathWidget(m[1].trim(), false),
      block: false,
    });
  }

  // ---- 图片 ![alt](src) ----
  const imageRe = /!\[([^\]]*)\]\(\s*([^)\s]+)(?:\s+"[^"]*")?\s*\)/g;
  while ((m = imageRe.exec(text)) !== null) {
    const from = m.index;
    const to = from + m[0].length;
    if (inCode(from, to)) continue;
    const line = state.doc.lineAt(from);
    if (overlaps(line.from, line.to, activeLines)) continue; // 编辑该行时保留 Markdown 原文
    const src = resolveImageSrc(m[2], opts.vaultRoot, opts.notePath);
    if (!src) continue;
    replaces.push({ from, to, widget: new ImageWidget(src, m[1]), block: false });
  }

  // ---- R8 双链 [[目标]] / [[目标|别名]] ----
  const wikiRe = /\[\[([^\[\]\n|]+)(?:\|([^\[\]\n]+))?\]\]/g;
  while ((m = wikiRe.exec(text)) !== null) {
    const from = m.index;
    const to = from + m[0].length;
    if (inCode(from, to)) continue;
    if (overlaps(from, to, claimed)) continue;
    const line = state.doc.lineAt(from);
    if (overlaps(line.from, line.to, activeLines)) continue; // 编辑该行时显示原始语法
    const target = m[1].trim();
    if (!target) continue;
    replaces.push({
      from,
      to,
      widget: new WikiLinkWidget(target, (m[2] ?? "").trim(), opts.onWikiLink),
      block: false,
    });
  }

  // ---- R8 标签 #tag 高亮（纯视觉，解析与索引在后端 links.rs） ----
  const tagRe = /(^|[\s(（【「"'>、，。；：！？])#([\p{L}\p{N}_\-\/]*[\p{L}_\-\/][\p{L}\p{N}_\-\/]*)/gu;
  while ((m = tagRe.exec(text)) !== null) {
    const from = m.index + m[1].length;
    const to = from + 1 + m[2].length;
    if (inCode(from, to)) continue;
    if (overlaps(from, to, claimed)) continue;
    const line = state.doc.lineAt(from);
    if (overlaps(line.from, line.to, activeLines)) continue;
    marks.push({ from, to, cls: "cm-md-tag" });
  }

  type Item = {
    kind: 0 | 1 | 2;
    from: number;
    to: number;
    deco: Decoration;
    block: boolean;
    /** 是否让方向键整段跳过（只有勾选框/公式/图片这类真 widget 需要） */
    atomic: boolean;
  };
  const items: Item[] = [];

  for (const [lineFrom, classes] of lineClasses) {
    items.push({
      kind: 0,
      from: lineFrom,
      to: lineFrom,
      deco: Decoration.line({ class: classes.join(" ") }),
      block: false,
      atomic: false,
    });
  }
  for (const r of replaces) {
    items.push({
      kind: 1,
      from: r.from,
      to: r.to,
      deco: Decoration.replace({ widget: r.widget ?? undefined, block: r.block }),
      block: r.block,
      // 隐藏标记符不能设 atomic：否则光标无法停到该行，也就永远看不见原文去编辑它
      atomic: r.widget !== null,
    });
  }
  for (const mk of marks) {
    items.push({
      kind: 2,
      from: mk.from,
      to: mk.to,
      deco: Decoration.mark({ class: mk.cls }),
      block: false,
      atomic: false,
    });
  }

  // RangeSetBuilder 要求严格按 (from, startSide) 升序，否则 finish() 直接抛
  // 「Ranges must be added sorted by `from` position and `startSide`」（整篇装饰器崩掉）。
  // 光按 kind 排不够：行级装饰 startSide 是 -2e8，块级 replace 是 -3e8-1，
  // 同一位置上行装饰反而该排在后面。所以先比 from，再比 startSide，最后才看 kind。
  items.sort(
    (a, b) => a.from - b.from || a.deco.startSide - b.deco.startSide || a.kind - b.kind || b.to - a.to,
  );

  const builder = new RangeSetBuilder<Decoration>();
  const atomicBuilder = new RangeSetBuilder<Decoration>();
  for (const item of items) {
    builder.add(item.from, item.to, item.deco);
    // 只有真 widget 才注册为 atomic，避免方向键落进不可见字符
    if (item.atomic) atomicBuilder.add(item.from, item.to, item.deco);
  }
  return { decorations: builder.finish(), atomic: atomicBuilder.finish() };
}

/* ---------------- 表格辅助 ---------------- */

/** 一行是否是表格行：首尾都有 `|`（允许前后空格）。 */
function isTableRow(text: string): boolean {
  return /^\s*\|.*\|\s*$/.test(text);
}

/** 分隔行：每格都是 `:?-+:?`，允许两端冒号表示对齐。 */
function isTableDivider(text: string): boolean {
  if (!isTableRow(text)) return false;
  const cells = splitTableRow(text);
  return cells.length > 0 && cells.every((c) => /^:?-+:?$/.test(c.trim()));
}

/**
 * 拆一行表格为单元格数组。
 *
 * 先掐掉首尾的 `|` 再 split，否则首尾会各多出一个空串，
 * 导致表头列数永远比数据行多 2。
 */
function splitTableRow(text: string): string[] {
  const trimmed = text.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((c) => c.trim());
}

/** 从分隔行解析每列对齐方式；`---` 无冒号时为 null（跟浏览器默认一致）。 */
function parseTableAligns(text: string): ("left" | "center" | "right" | null)[] {
  return splitTableRow(text).map((c) => {
    const cell = c.trim();
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    if (left) return "left";
    return null;
  });
}

/** 位置是否落在围栏代码块内（表格不能从代码块里长出来）。 */
function inFenceAt(tree: ReturnType<typeof syntaxTree>, pos: number): boolean {
  let node = tree.resolveInner(pos, 1);
  while (node) {
    if (node.name === "FencedCode" || node.name === "CodeBlock") return true;
    node = node.parent as typeof node;
  }
  return false;
}

/**
 * 块级替换（图表 mermaid、独立成块的 $$公式$$、表格）的整块替换。
 *
 * 为什么单独一个 StateField 而不是并进上面的 ViewPlugin：
 * CodeMirror 只允许 StateField / 初始扩展提供「block 装饰」和「替换换行」的装饰，
 * 由 ViewPlugin 提供会直接抛
 * `RangeError: Block decorations may not be specified via plugins`（整篇装饰器全崩）。
 * 图表要把多行围栏整段换成一张 SVG，块级公式要把 `$$…$$` 换成排版好的公式，
 * 正好两条都踩，所以必须走这里。
 */
function buildBlockWidgets(state: EditorState): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  const tree = syntaxTree(state);
  // 光标/选区碰到哪个块，哪个块就退回源码态，方便改图表的写法
  const touching = (from: number, to: number) =>
    state.selection.ranges.some((r) => r.from <= to && r.to >= from);

  const found: { from: number; to: number; widget: WidgetType }[] = [];

  // ---- 图表 ----
  tree.iterate({
    enter: (node) => {
      if (node.name !== "FencedCode") return;
      const first = state.doc.lineAt(node.from);
      const last = state.doc.lineAt(node.to);
      const fence = state.doc.sliceString(first.from, first.to);
      const langMatch = /^\s*(?:```+|~~~+)\s*([\w+#-]+)/.exec(fence);
      if ((langMatch?.[1] ?? "").toLowerCase() !== "mermaid") return;
      if (touching(first.from, last.to)) return;

      const hasClosing = /^\s*(?:```+|~~~+)\s*$/.test(state.doc.sliceString(last.from, last.to));
      const bodyFrom = Math.min(first.to + 1, state.doc.length);
      const bodyTo = hasClosing ? last.from : last.to;
      const code = bodyTo > bodyFrom ? state.doc.sliceString(bodyFrom, bodyTo).replace(/\n$/, "") : "";
      if (!code.trim()) return;

      found.push({ from: first.from, to: last.to, widget: new MermaidWidget(code, currentThemeKind()) });
    },
  });

  // ---- 块级公式 $$…$$ ----
  // 与行内公式的分工：这里只认「整行独自成块」的 $$（与 buildDecorations 里的判定一致），
  // 且同样遵循「光标所在块显示原文」，否则用户没法改公式。
  const MAX_SCAN = 300_000;
  if (state.doc.length <= MAX_SCAN) {
    const text = state.doc.toString();
    const blockMath = /\$\$([\s\S]+?)\$\$/g;
    let m: RegExpExecArray | null;
    while ((m = blockMath.exec(text)) !== null) {
      const from = m.index;
      const to = from + m[0].length;
      const startLine = state.doc.lineAt(from);
      const endLine = state.doc.lineAt(to);
      if (text.slice(startLine.from, from).trim() !== "") continue;
      if (text.slice(to, endLine.to).trim() !== "") continue;
      // 公式落在代码块里就不是公式
      if (tree.resolveInner(from, 1).name === "InlineCode") continue;
      let inFence = false;
      tree.iterate({
        from: startLine.from,
        to: endLine.to,
        enter: (n) => {
          if (n.name === "FencedCode" || n.name === "CodeBlock") inFence = true;
        },
      });
      if (inFence) continue;
      if (touching(startLine.from, endLine.to)) continue;
      const tex = m[1].trim();
      if (!tex) continue;
      found.push({ from: startLine.from, to: endLine.to, widget: new MathWidget(tex, true) });
    }
  }

  // ---- 表格 ----
  // 只认「连续的行，每行都以 | 开头结尾」，并紧跟着一行由 :?-+:? 组成的分隔行。
  // 连续的判定必须逐行做：Markdown 表格中间夹一个空行就断了，
  // 若用正则一次跨行匹配，会把下面不相干的段落也吞进表格。
  if (state.doc.length <= MAX_SCAN) {
    const total = state.doc.lines;
    for (let n = 1; n <= total; n++) {
      const line = state.doc.line(n);
      if (n > 1) {
        // 只从一张表的起始行开始：上一行也是表行就说明已经处理过
        const prev = state.doc.line(n - 1);
        if (isTableRow(prev.text)) continue;
      }
      if (!isTableRow(line.text)) continue;

      // 表头下一行必须是分隔行，否则这只是普通文本里带竖线的句子
      if (n + 1 > total) continue;
      const divider = state.doc.line(n + 1);
      if (!isTableDivider(divider.text)) continue;
      if (inFenceAt(tree, line.from)) continue;

      const aligns = parseTableAligns(divider.text);
      const headerRows = 1;
      const rows: RowData[] = [parseRow(state.doc, n)];
      let last = divider;
      for (let k = n + 2; k <= total; k++) {
        const next = state.doc.line(k);
        if (!isTableRow(next.text)) break;
        rows.push(parseRow(state.doc, k));
        last = next;
      }
      // 列数按表头对齐：短的补空单元格，长的截断，否则 <table> 会缺格
      padRows(rows, last.text);

      // 注意：这里刻意**不**做 `touching()` 剔除。
      // 表格与图表/公式不同——它不像围栏代码那样「退回源码才能编辑」，
      // 而是像 Typora 那样始终是真表格，改内容靠单元格自己承接。
      // 若在这里退回源码，光标一进表就整表散成 `| --- |`，正是要修的病根。
      found.push({
        from: line.from,
        to: last.to,
        widget: new TableWidget({
          rows,
          aligns,
          headerRows,
          renderInline,
          blockFrom: last.to,
        }),
      });
      n += rows.length; // 跳过已并入的表格行
    }
  }

  // RangeSetBuilder 要求按 from 升序；几类块可能交错出现，排一下更稳
  found.sort((a, b) => a.from - b.from);
  for (const f of found) {
    builder.add(f.from, f.to, Decoration.replace({ widget: f.widget, block: true }));
  }
  return builder.finish();
}

const blockWidgetField = StateField.define<DecorationSet>({
  create: (state) => buildBlockWidgets(state),
  update: (deco, tr) => {
    const refresh = tr.effects.some((e) => e.is(refreshMarkdownDecorations));
    if (tr.docChanged || tr.selection || refresh) return buildBlockWidgets(tr.state);
    return deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

/**
 * 创建 R2 装饰器扩展。
 * @param opts.vaultRoot 笔记库根目录（用于解析相对图片路径）
 */
export function createMarkdownDecorations(opts: DecorationOptions = {}): Extension {
  const Plugin = ViewPlugin.fromClass(
    class {
      decorations: DecorationSet;
      atomic: DecorationSet;
      constructor(view: EditorView) {
        const built = buildDecorations(view.state, opts);
        this.decorations = built.decorations;
        this.atomic = built.atomic;
      }
      update(update: ViewUpdate) {
        // 主题切换：图表颜色写死在 SVG 里，必须清缓存后整篇重建
        if (update.transactions.some((tr) => tr.effects.some((e) => e.is(refreshMarkdownDecorations)))) {
          clearMermaidCache();
          const built = buildDecorations(update.state, opts);
          this.decorations = built.decorations;
          this.atomic = built.atomic;
          return;
        }
        // 折叠/展开必须重建：箭头要翻转、代码块顶栏要从「折叠」变「展开」
        const foldTouched = update.transactions.some((tr) =>
          tr.effects.some((e) => e.is(foldEffect) || e.is(unfoldEffect)),
        );
        if (foldTouched) {
          const built = buildDecorations(update.state, opts);
          this.decorations = built.decorations;
          this.atomic = built.atomic;
          return;
        }
        if (update.docChanged || update.selectionSet || update.viewportChanged) {
          const built = buildDecorations(update.state, opts);
          this.decorations = built.decorations;
          this.atomic = built.atomic;
        }
      }
    },
    {
      decorations: (v) => v.decorations,
      provide: (plugin) =>
        EditorView.atomicRanges.of((view) => view.plugin(plugin)?.atomic ?? Decoration.none),
    },
  );
  return [Plugin, blockWidgetField];
}
