/**
 * 表格结构操作：增删行列、列对齐、格式化对齐。
 *
 * 为什么单独一个模块：`markdownCommands.ts` 只处理「行首前缀」和「插入片段」，
 * 而表格操作要读完整个表格块、按列索引重建全部行 —— 逻辑量足够独立。
 * 所有命令都只改被操作的那张表，且一次 dispatch 完成，撤销栈里就是一步。
 */
import { EditorSelection, type EditorState } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { isolateHistory } from "@codemirror/commands";

/** 一行表格（首尾都是 `|`）。 */
const ROW_RE = /^\s*\|.*\|\s*$/;
/** 分隔行：`| --- | :---: | ---: |`。 */
const DIVIDER_RE = /^\s*\|(?:\s*:?-{1,}:?\s*\|)+\s*$/;

interface Line {
  from: number;
  to: number;
  text: string;
}

interface TableBlock {
  /** 表格覆盖的所有行，按文档顺序；第一个是表头 */
  lines: Line[];
  /** 分隔行在 `lines` 里的下标（没有分隔行时为 -1） */
  dividerIndex: number;
  /** 光标落在 `lines` 里的第几行 */
  rowIndex: number;
  from: number;
  to: number;
}

/** 取出光标所在的那张表；不在表格里返回 null。 */
export function tableBlockAt(state: EditorState, pos: number): TableBlock | null {
  const cur = state.doc.lineAt(pos);
  if (!ROW_RE.test(cur.text)) return null;

  const lines: Line[] = [{ from: cur.from, to: cur.to, text: cur.text }];
  // 向上找
  let p = cur.from - 1;
  while (p >= 0) {
    const line = state.doc.lineAt(p);
    if (!ROW_RE.test(line.text)) break;
    lines.unshift({ from: line.from, to: line.to, text: line.text });
    p = line.from - 1;
  }
  const rowIndex = lines.length - 1;
  // 向下找
  let q = cur.to + 1;
  while (q <= state.doc.length) {
    const line = state.doc.lineAt(q);
    if (!ROW_RE.test(line.text)) break;
    lines.push({ from: line.from, to: line.to, text: line.text });
    if (line.to >= state.doc.length) break;
    q = line.to + 1;
  }

  const dividerIndex = lines.findIndex((l, i) => i > 0 && DIVIDER_RE.test(l.text));
  return { lines, dividerIndex, rowIndex, from: lines[0].from, to: lines[lines.length - 1].to };
}

/** 把 `| a | b |` 拆成 ["a","b"]（保留原始空白，交给 joinCells 决定）。 */
function splitCells(text: string): string[] {
  const t = text.trim();
  const body = t.startsWith("|") ? t.slice(1) : t;
  const trimmed = body.endsWith("|") ? body.slice(0, -1) : body;
  return trimmed.split("|");
}

/** 按统一格式拼回一行：`| a | b |`。 */
function joinCells(cells: string[]): string {
  return "| " + cells.map((c) => c.trim()).join(" | ") + " |";
}

/** 列数（以表头为准，至少 1）。 */
function columnCount(block: TableBlock): number {
  return Math.max(1, splitCells(block.lines[0].text).length);
}

/**
 * 光标在第几列（0 起）。
 *
 * 用「光标前有几个 `|`」来数：表格行以 `|` 开头，所以第 n 个单元格前面
 * 一定有 n+1 个竖线（含行首那个）。比按字符宽度换算稳，中文/英文都不受影响。
 */
function columnAt(state: EditorState, pos: number, block: TableBlock): number {
  const line = state.doc.lineAt(pos);
  const before = state.sliceDoc(line.from, pos);
  const bars = (before.match(/\|/g) ?? []).length;
  const col = Math.max(0, bars - 1);
  return Math.min(col, columnCount(block) - 1);
}

/** 一次替换整张表的文本，并把光标放回原来那一行同一列。 */
function applyTable(view: EditorView, block: TableBlock, next: string[], caretRow = 0, caretCol = 0): boolean {
  const text = next.join("\n");
  // 光标行起点必须按「新文本」累加算，不能用 block.lines[caretRow].from ——
  // 插行时新行数比旧行数多，caretRow 可能越过旧数组末尾（曾在这里抛
  // `Cannot read properties of undefined (reading 'from')`）。
  const row = Math.max(0, Math.min(caretRow, next.length - 1));
  let rowStart = block.from;
  for (let i = 0; i < row; i++) rowStart += next[i].length + 1;
  view.dispatch({
    changes: { from: block.from, to: block.to, insert: text },
    selection: EditorSelection.cursor(
      Math.min(rowStart + cellOffsetInLine(next[row], caretCol), block.from + text.length)
    ),
    // 每次表格操作在撤销栈里单独成一步：否则连续几次插行/插列会被 history 合并，
    // 用户按 Ctrl+Z 想撤一步，结果一撤到底。
    annotations: isolateHistory.of("full"),
  });
  view.focus();
  return true;
}

/** 在一行文本里，第 col 个单元格内容的起始偏移（跳过 `| ` 前缀）。 */
function cellOffsetInLine(text: string, col: number): number {
  let idx = -1;
  for (let i = 0; i < col; i++) {
    idx = text.indexOf("|", idx + 1);
    if (idx < 0) break;
  }
  const base = idx >= 0 ? idx + 1 : 0;
  // 跳过紧随的空格，落进单元格内容里
  return base + (text[base] === " " ? 1 : 0);
}

/** 空单元格占位：一个空格，保证 `| |` 仍然合法。 */
const EMPTY = " ";

/** 在某行上方/下方插入一行。 */
export const tableAddRow =
  (where: "above" | "below") =>
  (view: EditorView): boolean => {
    const { state } = view;
    const block = tableBlockAt(state, state.selection.main.head);
    if (!block) return false;
    const cols = columnCount(block);
    const blank = joinCells(Array.from({ length: cols }, () => EMPTY));
    // 分隔行之后才是数据区；在表头上方插入没有意义，统一落到分隔行下方
    const minRow = block.dividerIndex >= 0 ? block.dividerIndex + 1 : 1;
    let at = block.rowIndex;
    if (where === "above") at = Math.max(at, minRow);
    else at = Math.max(at + 1, minRow);
    const next = block.lines.map((l) => l.text);
    next.splice(at, 0, blank);
    return applyTable(view, block, next, at, 0);
  };

/** 删除光标所在行；表头与分隔行不删。 */
export const tableDeleteRow = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  const keepUntil = block.dividerIndex >= 0 ? block.dividerIndex : 0;
  // 光标在表头/分隔行上：那是表结构，不删
  if (block.rowIndex <= keepUntil) return false;
  // 允许删到只剩表头 + 分隔行 —— 那仍是一张合法的空表（`| a | b |` / `| --- | --- |`），
  // 用户想清空数据再填是正常需求。早先这里拦了一道「只剩结构行就不删」，
  // 结果是「只有一个数据行」的表格怎么点都没反应，看起来像按钮坏了。
  const next = block.lines.map((l) => l.text);
  next.splice(block.rowIndex, 1);
  const caret = Math.max(keepUntil + 1, Math.min(block.rowIndex, next.length - 1));
  return applyTable(view, block, next, caret, 0);
};

/** 在光标所在列的左/右侧插入一列。 */
export const tableAddColumn =
  (where: "left" | "right") =>
  (view: EditorView): boolean => {
    const { state } = view;
    const block = tableBlockAt(state, state.selection.main.head);
    if (!block) return false;
    const col = columnAt(state, state.selection.main.head, block);
    const at = where === "left" ? col : col + 1;
    const next = block.lines.map((line, i) => {
      const cells = splitCells(line.text);
      // 分隔行插入对齐占位，数据行插入空格
      cells.splice(at, 0, i === block.dividerIndex ? "---" : EMPTY);
      return joinCells(cells);
    });
    return applyTable(view, block, next, block.rowIndex, at);
  };

/** 删除光标所在列；只剩一列时不删。 */
export const tableDeleteColumn = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  if (columnCount(block) <= 1) return false;
  const col = columnAt(state, state.selection.main.head, block);
  const next = block.lines.map((line) => {
    const cells = splitCells(line.text);
    cells.splice(col, 1);
    return joinCells(cells);
  });
  return applyTable(view, block, next, block.rowIndex, Math.max(0, col - 1));
};

/** 设置光标所在列的对齐方式（改写分隔行里的 `:---:`）。 */
export const tableAlign =
  (align: "left" | "center" | "right") =>
  (view: EditorView): boolean => {
    const { state } = view;
    const block = tableBlockAt(state, state.selection.main.head);
    if (!block || block.dividerIndex < 0) return false;
    const col = columnAt(state, state.selection.main.head, block);
    const marker = align === "left" ? ":---" : align === "center" ? ":---:" : "---:";
    const next = block.lines.map((line, i) => {
      if (i !== block.dividerIndex) return line.text;
      const cells = splitCells(line.text);
      if (col < cells.length) cells[col] = marker;
      return joinCells(cells);
    });
    return applyTable(view, block, next, block.rowIndex, col);
  };

/**
 * 把光标所在行上移/下移一行（Typora 的 Move Row Up/Down）。
 *
 * 边界：表头行和分隔行是表结构，不参与交换；数据行也不能越过分隔行。
 * 所以「第一个数据行」上移、「最后一个数据行」下移都是空操作 —— 返回 false
 * 让上层可以据此提示「已经到头了」，而不是悄悄什么都没做。
 */
export const tableMoveRow =
  (where: "up" | "down") =>
  (view: EditorView): boolean => {
    const { state } = view;
    const block = tableBlockAt(state, state.selection.main.head);
    if (!block) return false;
    const firstData = block.dividerIndex >= 0 ? block.dividerIndex + 1 : 1;
    const from = block.rowIndex;
    const to = where === "up" ? from - 1 : from + 1;
    // 两头都不能碰表头/分隔行，也不能出表
    if (from < firstData || to < firstData || to > block.lines.length - 1) return false;
    const next = block.lines.map((l) => l.text);
    // 交换两行文本，光标跟着走到新位置 —— 否则连按两次会把同一行来回挪
    [next[from], next[to]] = [next[to], next[from]];
    return applyTable(view, block, next, to, 0);
  };

/**
 * 把光标所在列左移/右移一列（Typora 的 Move Column Left/Right）。
 *
 * 分隔行要跟着一起换，否则对齐标记会留在原来的列上，语义就错了。
 */
export const tableMoveColumn =
  (where: "left" | "right") =>
  (view: EditorView): boolean => {
    const { state } = view;
    const block = tableBlockAt(state, state.selection.main.head);
    if (!block) return false;
    const from = columnAt(state, state.selection.main.head, block);
    const to = where === "left" ? from - 1 : from + 1;
    if (from < 0 || to < 0 || to > columnCount(block) - 1) return false;
    const next = block.lines.map((line) => {
      const cells = splitCells(line.text);
      [cells[from], cells[to]] = [cells[to], cells[from]];
      return joinCells(cells);
    });
    return applyTable(view, block, next, block.rowIndex, to);
  };

/**
 * 删除整张表（连同它占的行一起删掉）。
 *
 * 删完把光标放到表格原来的起始位置。表格前后各带一个换行一起吃掉：
 * 只吃前面那个会留下 `前言\n\n\n后记` 这样的连续空行；只吃后面那个则会把
 * 前文的空行也吞掉。两头都吃，剩下的正是原来前后文之间那一个分隔空行。
 */
export const tableDeleteTable = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  const from = block.from > 0 ? block.from - 1 : block.from;
  const to = block.to < state.doc.length ? block.to + 1 : block.to;
  view.dispatch({
    changes: { from, to, insert: "" },
    selection: EditorSelection.cursor(Math.min(from, state.doc.length)),
    annotations: isolateHistory.of("full"),
  });
  view.focus();
  return true;
};

/** 把整张表按 Markdown 原样复制到剪贴板（Typora 的 Copy Table）。 */
export const tableCopyMarkdown = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  const text = block.lines.map((l) => l.text).join("\n");
  void navigator.clipboard?.writeText(text).catch(() => {});
  return true;
};

/** 把整张表转成 HTML `<table>` 复制到剪贴板（Typora 的 Copy Table as HTML）。 */
export const tableCopyHtml = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  const rows = block.lines.map((l) => splitCells(l.text).map((c) => c.trim()));
  const html = [
    "<table>",
    ...rows.map((cells, i) => {
      if (i === block.dividerIndex) return "";
      const tag = i === 0 ? "th" : "td";
      return `  <tr>${cells.map((c) => `<${tag}>${escapeHtml(c)}</${tag}>`).join("")}</tr>`;
    }),
    "</table>",
  ]
    .filter(Boolean)
    .join("\n");
  void navigator.clipboard?.writeText(html).catch(() => {});
  return true;
};

/** HTML 文本节点转义；只处理会破坏结构的三个字符。 */
function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** 终端里 CJK 与全角字符占两格，格式化对齐要按显示宽度算而不是字符数。 */
function displayWidth(s: string): number {
  let w = 0;
  for (const ch of s) {
    const code = ch.codePointAt(0) ?? 0;
    w +=
      (code >= 0x1100 && code <= 0x115f) ||
      (code >= 0x2e80 && code <= 0xa4cf) ||
      (code >= 0xac00 && code <= 0xd7a3) ||
      (code >= 0xf900 && code <= 0xfaff) ||
      (code >= 0xfe30 && code <= 0xfe6f) ||
      (code >= 0xff00 && code <= 0xff60) ||
      (code >= 0xffe0 && code <= 0xffe6)
        ? 2
        : 1;
  }
  return w;
}

/**
 * 把整张表的竖线对齐（列宽取该列最宽内容）。
 * 源码看起来整齐，同时不改变任何语义与内容。
 */
export const tableFormat = (view: EditorView): boolean => {
  const { state } = view;
  const block = tableBlockAt(state, state.selection.main.head);
  if (!block) return false;
  const rows = block.lines.map((l) => splitCells(l.text).map((c) => c.trim()));
  const cols = Math.max(...rows.map((r) => r.length));
  // 分隔行不参与列宽计算：`---` 的长度是语法占位，不反映内容
  const widths = Array.from({ length: cols }, (_, c) =>
    Math.max(
      3,
      ...rows.map((r, i) => (i === block.dividerIndex ? 0 : displayWidth(r[c] ?? "")))
    )
  );
  // 这里不能复用 joinCells：它会把单元格 trim 掉，补出来的空格会被一起吃走，
  // 格式化就成了空操作。所以按「补空格后的最终文本」直接拼。
  const next = rows.map((r, i) => {
    const cells = Array.from({ length: cols }, (_, c) => {
      const cell = r[c] ?? "";
      if (i === block.dividerIndex) {
        // 对齐标记保留原样，长度不足 3 时补足成 `---`
        const mark = cell.trim() || "---";
        return mark.padEnd(3, "-").slice(0, Math.max(3, mark.length));
      }
      const pad = " ".repeat(Math.max(0, widths[c] - displayWidth(cell)));
      return cell + pad;
    });
    return "| " + cells.join(" | ") + " |";
  });
  return applyTable(view, block, next, block.rowIndex, 0);
};
