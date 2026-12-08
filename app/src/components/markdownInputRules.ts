/**
 * Typora 风格的「输入即格式化」与快捷键。
 *
 * 说明：`# `、`- `、`> `、`1. ` 这些本身就是合法 Markdown，打出来就已经成形，
 * 不需要额外转换；真正需要拦截的是那些「继续打字会出洋相」的情形：
 * - 打 ``` 回车：自动补上收尾围栏，光标停在中间那行
 * - 打 $$ 回车：自动补上收尾的 $$
 * - 打 | a | b | 回车：自动补出分隔行和一行空数据
 */
import { EditorSelection, Prec } from "@codemirror/state";
import { keymap, type EditorView } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";
import type { SyntaxNode } from "@lezer/common";
import {
  indentSelection,
  insertCodeBlock,
  insertHr,
  insertLink,
  insertMath,
  insertTable,
  setHeading,
  toggleBold,
  toggleBulletList,
  toggleInlineCode,
  toggleItalic,
  toggleOrderedList,
  toggleQuote,
  toggleStrike,
  toggleTaskList,
  tableTab,
  tableTabBack,
} from "./markdownCommands";
import {
  tableAddColumn,
  tableAddRow,
  tableDeleteRow,
} from "./tableCommands";

/** 光标所在的最内层围栏代码块/缩进代码块节点。 */
function codeNodeAt(view: EditorView, pos: number): SyntaxNode | null {
  let node: SyntaxNode | null = syntaxTree(view.state).resolveInner(pos, -1);
  while (node) {
    if (node.name === "FencedCode" || node.name === "CodeBlock") return node;
    node = node.parent;
  }
  return null;
}

/** 光标是否位于围栏代码块/代码块内部（此时回车不该做任何 Markdown 变换）。 */
function inCodeBlock(view: EditorView, pos: number): boolean {
  return codeNodeAt(view, pos) !== null;
}

const FENCE_LINE = /^```([\w+-]*)\s*$/;
const MATH_LINE = /^\$\$\s*$/;
const TABLE_ROW = /^\s*\|(.+)\|\s*$/;
const TABLE_DIVIDER = /^\s*\|[\s:|-]+\|\s*$/;

/**
 * 回车前的前置变换。返回 true 表示已自行处理，不再走默认换行。
 */
function smartEnter(view: EditorView): boolean {
  const { state } = view;
  const range = state.selection.main;
  if (!range.empty) return false;
  const line = state.doc.lineAt(range.from);
  // 只在行尾回车时起作用，行中间回车保持默认行为
  if (range.from !== line.to) return false;

  const text = line.text;

  // ```lang ⏎ → 补收尾围栏
  //
  // 注意：这里必须先于「在代码块内则不处理」的判断。因为只打了一行 ```js
  // 时，语法树已经把它当成一个还没闭合的 FencedCode，光标就在这个节点内部；
  // 若先判「在代码块里」就直接返回，收尾围栏永远补不上。
  // 真正的区分是：这一行是不是该代码块的**起始行**——
  // 是起始行 = 刚开围栏，要补收尾；不是起始行 = 正在写内容或写收尾，交回默认行为。
  const fence = FENCE_LINE.exec(text);
  if (fence) {
    const node = codeNodeAt(view, range.from);
    const opensHere = node !== null && state.doc.lineAt(node.from).from === line.from;
    if (opensHere) {
      const closing = "\n\n```";
      view.dispatch({
        changes: { from: line.to, insert: closing },
        selection: EditorSelection.cursor(line.to + 1),
      });
      view.focus();
      return true;
    }
    return false;
  }

  if (inCodeBlock(view, range.from - 1)) return false;

  // $$ ⏎ → 补收尾 $$
  if (MATH_LINE.test(text)) {
    const closing = "\n\n$$";
    view.dispatch({
      changes: { from: line.to, insert: closing },
      selection: EditorSelection.cursor(line.to + 1),
    });
    view.focus();
    return true;
  }

  // | a | b | ⏎ → 补分隔行 + 一行空数据
  const row = TABLE_ROW.exec(text);
  if (row && !TABLE_DIVIDER.test(text)) {
    const cols = Math.max(1, row[1].split("|").length);
    const divider = "\n| " + Array.from({ length: cols }, () => "---").join(" | ") + " |";
    const blank = "\n| " + Array.from({ length: cols }, () => "   ").join(" | ") + " |";
    view.dispatch({
      changes: { from: line.to, insert: divider + blank },
      selection: EditorSelection.cursor(line.to + divider.length + 3),
    });
    view.focus();
    return true;
  }

  return false;
}

/**
 * 高优先级键位：必须压过 `markdown()` 自带的 Enter 绑定，
 * 否则「回车继续列表」会先吃掉事件，围栏与表格就拿不到回车。
 */
export const markdownSmartKeymap = Prec.highest(
  keymap.of([
    { key: "Enter", run: smartEnter },
    // Tab 一职两用：表格里跳格，正文里缩进（2 空格）。两者都是 `run`，
    // 表格版先返回 true 就吃掉；不在表格里时落到缩进命令，
    // 否则 CodeMirror 默认会在光标处插一个制表符，把整行顶成代码块。
    { key: "Tab", run: (view) => tableTab()(view) || indentSelection(false)(view), shift: (view) => tableTabBack(view) || indentSelection(true)(view) },
  ])
);

/** Typora 的格式化快捷键。放在默认键位之后，冲突时以这里为准。 */
export const markdownFormatKeymap = Prec.high(
  keymap.of([
    // 行内样式
    { key: "Mod-b", run: toggleBold },
    { key: "Mod-i", run: toggleItalic },
    { key: "Mod-Shift-x", run: toggleStrike },
    { key: "Mod-e", run: toggleInlineCode },
    { key: "Mod-k", run: insertLink },
    // 标题：Mod-0 回到正文，Mod-1..6 对应六级
    { key: "Mod-0", run: setHeading(0) },
    { key: "Mod-1", run: setHeading(1) },
    { key: "Mod-2", run: setHeading(2) },
    { key: "Mod-3", run: setHeading(3) },
    { key: "Mod-4", run: setHeading(4) },
    { key: "Mod-5", run: setHeading(5) },
    { key: "Mod-6", run: setHeading(6) },
    // 块级元素
    { key: "Mod-Shift-q", run: toggleQuote },
    { key: "Mod-Shift-8", run: toggleBulletList },
    { key: "Mod-Shift-7", run: toggleOrderedList },
    { key: "Mod-Shift-9", run: toggleTaskList },
    { key: "Mod-Shift-k", run: insertCodeBlock },
    { key: "Mod-Shift-m", run: insertMath },
    { key: "Mod-t", run: insertTable(3, 2) },
    { key: "Mod-Shift-h", run: insertHr },
    // 表格结构：Alt+Enter 下方加行、Alt+Shift+Enter 上方加行；
    // Alt+←/→ 左右加列，Alt+Backspace 删行 —— 与 Excel 的直觉一致
    { key: "Alt-Enter", run: tableAddRow("below") },
    { key: "Alt-Shift-Enter", run: tableAddRow("above") },
    { key: "Alt-ArrowRight", run: tableAddColumn("right") },
    { key: "Alt-ArrowLeft", run: tableAddColumn("left") },
    { key: "Alt-Backspace", run: tableDeleteRow },
  ])
);
