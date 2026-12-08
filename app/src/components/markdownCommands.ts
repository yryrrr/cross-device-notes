/** 表格单元格跳转、自动补行。 */
import { EditorSelection, type EditorState } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";

/**
 * 给定位置是否落在代码里（围栏代码块、缩进代码块，或行内代码）。
 *
 * 为什么需要：下面几个命令都靠「这一行长什么样」来判断结构，
 * 而代码块里的 `| a | b |` 长得和表格行一模一样。只按正则判断，
 * 就会把代码里的一段管道文本当成表格去缩进/跳格，把代码改坏。
 * 语法树是唯一可靠的判据。
 */
function inCode(state: EditorState, pos: number): boolean {
  let node = syntaxTree(state).resolveInner(pos, -1);
  while (node) {
    if (
      node.name === "FencedCode" ||
      node.name === "CodeBlock" ||
      node.name === "InlineCode"
    ) {
      return true;
    }
    node = node.parent as typeof node;
  }
  return false;
}

/** 一段行首前缀的识别结果。 */
interface PrefixInfo {
  kind: "heading" | "bullet" | "ordered" | "task" | "quote";
  /** 前缀（含缩进与标记符后的空格）的字符长度 */
  len: number;
  /** 前导缩进，缩进在切换类型时保留 */
  indent: string;
  /** 标题级别（仅 kind==="heading"） */
  level?: number;
  /** 有序列表的序号（仅 kind==="ordered"） */
  number?: number;
}

const HEADING_RE = /^(#{1,6})\s+/;
const TASK_RE = /^(\s*)([-*+])\s+\[[ xX]\]\s+/;
const BULLET_RE = /^(\s*)([-*+])\s+/;
const ORDERED_RE = /^(\s*)(\d{1,9})[.)]\s+/;
const QUOTE_RE = /^(\s*)>\s?/;

/** 识别一行开头的 Markdown 块标记。顺序很重要：任务项要先于普通列表匹配。 */
export function parsePrefix(text: string): PrefixInfo | null {
  let m = TASK_RE.exec(text);
  if (m) {
    return { kind: "task", len: m[0].length, indent: m[1] };
  }
  m = BULLET_RE.exec(text);
  if (m) {
    return { kind: "bullet", len: m[0].length, indent: m[1] };
  }
  m = ORDERED_RE.exec(text);
  if (m) {
    return {
      kind: "ordered",
      len: m[0].length,
      indent: m[1],
      number: Number(m[2]),
    };
  }
  m = QUOTE_RE.exec(text);
  if (m) {
    return { kind: "quote", len: m[0].length, indent: m[1] };
  }
  m = HEADING_RE.exec(text);
  if (m) {
    return {
      kind: "heading",
      len: m[0].length,
      indent: "",
      level: m[1].length,
    };
  }
  return null;
}

interface LineChange {
  from: number;
  to: number;
  insert: string;
}

/** 对选区覆盖的每一行调用一次 fn，收集变更并一次性派发。 */
function eachLine(
  view: EditorView,
  fn: (state: EditorState, line: { from: number; to: number; text: string }) => LineChange | null
): boolean {
  const { state } = view;
  const changes: LineChange[] = [];
  const seen = new Set<number>();
  for (const range of state.selection.ranges) {
    let pos = range.from;
    for (;;) {
      const line = state.doc.lineAt(pos);
      if (!seen.has(line.from)) {
        seen.add(line.from);
        const change = fn(state, line);
        if (change) changes.push(change);
      }
      if (line.to >= range.to || line.to >= state.doc.length) break;
      pos = line.to + 1;
    }
  }
  if (!changes.length) return false;
  changes.sort((a, b) => a.from - b.from);
  view.dispatch({ changes });
  view.focus();
  return true;
}

/** 用一个新前缀替换行首原有的块标记。 */
function replacePrefix(
  line: { from: number; to: number; text: string },
  next: string
): LineChange | null {
  const info = parsePrefix(line.text);
  const oldLen = info?.len ?? 0;
  if (line.text.slice(oldLen) === "" && next === "" && oldLen === 0) return null;
  return { from: line.from, to: line.from + oldLen, insert: next };
}

/**
 * 切换行首块标记。
 *
 * 传 `null` 表示「清掉标记变回普通段落」。已经是指定类型时再次触发会取消，
 * 与 Typora 的行为一致（同一个快捷键按两次回到正文）。
 */
function toggleBlockPrefix(
  kind: PrefixInfo["kind"],
  build: (indent: string, level: number) => string,
  opts: { level?: number } = {}
): (view: EditorView) => boolean {
  return (view) =>
    eachLine(view, (_state, line) => {
      const info = parsePrefix(line.text);
      const already =
        info?.kind === kind &&
        (kind !== "heading" || info.level === opts.level);
      if (already) {
        return replacePrefix(line, "");
      }
      const indent = info?.indent ?? /^\s*/.exec(line.text)?.[0] ?? "";
      return replacePrefix(line, build(indent, opts.level ?? 0));
    });
}

export const toggleBold = (view: EditorView) => wrapSelection(view, "**");
export const toggleItalic = (view: EditorView) => wrapSelection(view, "*");
export const toggleStrike = (view: EditorView) => wrapSelection(view, "~~");
export const toggleInlineCode = (view: EditorView) => wrapSelection(view, "`");

/**
 * 用标记符包裹选区；已包裹则解除。
 *
 * 三种「已包裹」情形都要认：标记符在选区外侧、标记符被一起选中、
 * 以及空选区但光标正好夹在两个标记符之间。
 */
export function wrapSelection(view: EditorView, marker: string): boolean {
  const { state } = view;
  const len = marker.length;
  view.dispatch(
    state.changeByRange((range) => {
      const { from, to } = range;
      const doc = state.doc;

      // 情形一：标记符紧贴选区外侧
      if (from >= len && to + len <= doc.length) {
        const before = state.sliceDoc(from - len, from);
        const after = state.sliceDoc(to, to + len);
        if (before === marker && after === marker) {
          return {
            changes: [
              { from: from - len, to: from, insert: "" },
              { from: to, to: to + len, insert: "" },
            ],
            range: EditorSelection.range(from - len, to - len),
          };
        }
      }

      // 情形二：选区自己把标记符包了进去
      const selected = state.sliceDoc(from, to);
      if (
        selected.length >= len * 2 &&
        selected.startsWith(marker) &&
        selected.endsWith(marker)
      ) {
        const inner = selected.slice(len, selected.length - len);
        return {
          changes: { from, to, insert: inner },
          range: EditorSelection.range(from, from + inner.length),
        };
      }

      // 情形三：插入包裹，保持选区落在原文字上
      return {
        changes: { from, to, insert: marker + selected + marker },
        range: EditorSelection.range(from + len, from + len + selected.length),
      };
    })
  );
  view.focus();
  return true;
}

/** 设置标题级别；`0` 表示变回普通段落。 */
export const setHeading = (level: number) =>
  toggleBlockPrefix("heading", (_indent, lv) => (lv === 0 ? "" : `${"#".repeat(lv)} `), {
    level,
  });

export const toggleQuote = toggleBlockPrefix("quote", (indent) => `${indent}> `);
export const toggleBulletList = toggleBlockPrefix("bullet", (indent) => `${indent}- `);
export const toggleOrderedList = toggleBlockPrefix("ordered", (indent) => `${indent}1. `);
export const toggleTaskList = toggleBlockPrefix("task", (indent) => `${indent}- [ ] `);

/** 把选区内容整块包进围栏代码块；空选区则插入一对围栏并停在中缝。 */
export const insertCodeBlock = (view: EditorView): boolean => {
  const { state } = view;
  const range = state.selection.main;
  const selected = state.sliceDoc(range.from, range.to);

  if (selected.includes("\n") || selected.length > 0) {
    const block = "```\n" + selected + "\n```";
    view.dispatch({
      changes: { from: range.from, to: range.to, insert: block },
      selection: EditorSelection.range(range.from + 4, range.from + 4 + selected.length),
    });
    view.focus();
    return true;
  }

  // 空选区：另起一段插入 ``` ```，光标停在中间空行
  const line = state.doc.lineAt(range.from);
  const atLineStart = range.from === line.from;
  const lead = atLineStart && line.text.trim() === "" ? "" : "\n\n";
  const insert = `${lead}\`\`\`\n\n\`\`\``;
  const caret = range.from + lead.length + 4;
  view.dispatch({
    changes: { from: range.from, to: range.to, insert },
    selection: EditorSelection.cursor(caret),
  });
  view.focus();
  return true;
};

/** 插入表格：`cols` 列 `rows` 行（不含表头与分隔行）。 */
export function buildTable(cols: number, rows: number): string {
  const safeCols = Math.max(1, Math.min(12, cols));
  const safeRows = Math.max(0, Math.min(50, rows));
  const header = `| ${Array.from({ length: safeCols }, (_, i) => `列 ${i + 1}`).join(" | ")} |`;
  const divider = `| ${Array.from({ length: safeCols }, () => "---").join(" | ")} |`;
  const body = Array.from(
    { length: safeRows },
    () => `| ${Array.from({ length: safeCols }, () => "   ").join(" | ")} |`
  );
  return [header, divider, ...body].join("\n");
}

export const insertTable = (cols = 3, rows = 2) => (view: EditorView) =>
  insertSnippet(view, buildTable(cols, rows), 2);

/** 在光标处插入一段独立内容，光标按 offset 落在其中。 */
export function insertSnippet(view: EditorView, snippet: string, caretOffset: number): boolean {
  const { state } = view;
  const range = state.selection.main;
  const line = state.doc.lineAt(range.from);
  const beforeOnLine = state.sliceDoc(line.from, range.from);
  const afterOnLine = state.sliceDoc(range.to, line.to);
  const lead = beforeOnLine.trim() === "" ? "" : "\n\n";
  const tail = afterOnLine.trim() === "" ? "" : "\n";
  const insert = lead + snippet + tail;
  const caret = range.from + lead.length + Math.min(caretOffset, snippet.length);
  view.dispatch({
    changes: { from: range.from, to: range.to, insert },
    selection: EditorSelection.cursor(caret),
  });
  view.focus();
  return true;
}

export const insertHr = (view: EditorView) => insertSnippet(view, "---", 3);

/** 插入链接：选中文字时把它当链接文本，否则留占位并选中让用户直接改写。 */
export const insertLink = (view: EditorView): boolean => {
  const { state } = view;
  const range = state.selection.main;
  const selected = state.sliceDoc(range.from, range.to) || "链接文字";
  const insert = `[${selected}](url)`;
  const urlStart = range.from + selected.length + 3;
  view.dispatch({
    changes: { from: range.from, to: range.to, insert },
    selection: EditorSelection.range(urlStart, urlStart + 3),
  });
  view.focus();
  return true;
};

/** 行内公式 `$…$`；选中多行或空行时给块级 `$$…$$`。 */
export const insertMath = (view: EditorView): boolean => {
  const { state } = view;
  const range = state.selection.main;
  const selected = state.sliceDoc(range.from, range.to);
  if (selected.includes("\n")) {
    const block = `$$\n${selected}\n$$`;
    view.dispatch({
      changes: { from: range.from, to: range.to, insert: block },
      selection: EditorSelection.range(range.from + 3, range.from + 3 + selected.length),
    });
    view.focus();
    return true;
  }
  const insert = `$${selected}$`;
  view.dispatch({
    changes: { from: range.from, to: range.to, insert },
    selection: EditorSelection.range(range.from + 1, range.from + 1 + selected.length),
  });
  view.focus();
  return true;
};

/* ---------------- 表格内 Tab 跳格 ---------------- */

/** 光标所在行是否是一行表格（以 `|` 开头结尾）。 */
function tableRowAt(state: EditorState, pos: number): { from: number; to: number; text: string } | null {
  const line = state.doc.lineAt(pos);
  if (!/^\s*\|.*\|\s*$/.test(line.text)) return null;
  // 代码块里的 `| a | b |` 不是表格：跳格会毁掉代码排版
  if (inCode(state, pos)) return null;
  return line;
}

/**
 * 在表格里按 Tab：跳到下一个单元格；已在最后一格就换到下一行，
 * 若已是最后一行则照当前行的列数补一行。
 *
 * 不是表格时返回 false，交回默认的缩进行为。
 */
export const tableTab =
  (backwards = false) =>
  (view: EditorView): boolean => {
    const { state } = view;
    const range = state.selection.main;
    // 有选区时不跳格：多行选中按 Tab 的语义是「缩进这几行」，
    // 若在这里跳到下一个单元格，整段选中会被悄悄丢成一个光标。
    if (!range.empty) return false;
    const row = tableRowAt(state, range.from);
    if (!row) return false;

    if (backwards) {
      const before = state.sliceDoc(row.from, range.from);
      const idx = before.lastIndexOf("|");
      if (idx <= 0) return false;
      let pos = row.from + idx - 1;
      while (pos > row.from && state.sliceDoc(pos - 1, pos) === " ") pos -= 1;
      view.dispatch({ selection: EditorSelection.cursor(pos) });
      view.focus();
      return true;
    }

    // 从光标往后找下一个 |，跳过它和紧随的空格
    const after = state.sliceDoc(range.from, row.to);
    const idx = after.indexOf("|");
    if (idx >= 0) {
      let pos = range.from + idx + 1;
      if (state.sliceDoc(pos, pos + 1) === " ") pos += 1;
      view.dispatch({ selection: EditorSelection.cursor(pos) });
      view.focus();
      return true;
    }

    // 本行最后一个单元格 → 换到下一行（若下一行也是表格）
    const nextLineStart = row.to + 1;
    if (nextLineStart <= state.doc.length) {
      const nextLine = state.doc.lineAt(nextLineStart);
      if (/^\s*\|.*\|\s*$/.test(nextLine.text) && !/^\s*\|[\s|:-]+\|\s*$/.test(nextLine.text)) {
        let pos = nextLine.from + 1;
        if (state.sliceDoc(pos, pos + 1) === " ") pos += 1;
        view.dispatch({ selection: EditorSelection.cursor(pos) });
        view.focus();
        return true;
      }
    }

    // 表格末尾追加一行，列数沿用当前行
    const cells = Math.max(1, row.text.split("|").length - 2);
    const newRow = "\n| " + Array.from({ length: cells }, () => "   ").join(" | ") + " |";
    view.dispatch({
      changes: { from: row.to, insert: newRow },
      selection: EditorSelection.cursor(row.to + 3),
    });
    view.focus();
    return true;
  };

/** 表格行末按 Shift+Tab 回退一格。 */
export const tableTabBack = tableTab(true);

/* ---------------- 正文缩进（Tab / Shift+Tab） ---------------- */

/** 缩进单位：两个空格。Markdown 里 4 空格会把行变成代码块，2 空格是列表嵌套的安全值。 */
const INDENT_UNIT = "  ";

/**
 * 正文里按 Tab 缩进、Shift+Tab 反缩进。
 *
 * 为什么需要单独的 `run`：`basicSetup` 自带的 Tab 只做「插入制表符」，
 * 在 Markdown 里会把行顶成代码块，而列表嵌套又需要按级别缩进。
 * 这里统一成 2 空格，并对**整行/多行**生效——选中几行一起按 Tab，
 * 才是整理笔记时真正想要的（Typora 也是这样）。
 *
 * 表格内不拦截：那一格交给 `tableTab` 跳格（它在更高的优先级上）。
 */
export const indentSelection =
  (backwards = false) =>
  (view: EditorView): boolean => {
    const { state } = view;
    // `to` 只在删除时给出；插入时省略即表示纯插入，省掉一个等于 from 的冗余字段
    const changes: { from: number; to?: number; insert: string }[] = [];

    for (const range of state.selection.ranges) {
      const startLine = state.doc.lineAt(range.from);
      const endLine = state.doc.lineAt(range.to);
      for (let n = startLine.number; n <= endLine.number; n++) {
        const line = state.doc.line(n);
        // 空行不缩进：在列表末尾按 Tab 时不该留下尾随空格
        if (!line.text.trim()) continue;
        // 表格行绝不缩进：行首一旦有空格，`|` 就不再是表格首列，整张表会散架。
        // 表格末格按 Tab 时 `tableTab` 会返回 false 落到这里，必须在这里挡住。
        // 代码块要排除：`inCode` 为真时这只是一段长得像表格的代码，该照常缩进。
        if (/^\s*\|.*\|\s*$/.test(line.text) && !inCode(state, line.from)) continue;

        if (backwards) {
          const lead = /^[ \t]*/.exec(line.text)?.[0] ?? "";
          if (!lead) continue;
          // 反缩进时整段匹配：制表符算一个单位，空格按 2 个一组退
          const remove = lead.startsWith("\t")
            ? 1
            : Math.min(INDENT_UNIT.length, lead.length);
          changes.push({ from: line.from, to: line.from + remove, insert: "" });
        } else {
          changes.push({ from: line.from, insert: INDENT_UNIT });
        }
      }
    }

    if (!changes.length) return false;
    // 撤销时「一次 Tab」应当整体回退，所以用一个事务提交，不额外拆包
    view.dispatch({ changes });
    view.focus();
    return true;
  };
