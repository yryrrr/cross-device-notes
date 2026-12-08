import { EditorView } from "@codemirror/view";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { tags } from "@lezer/highlight";

/**
 * 编辑器外观层
 *
 * 刻意**不按主题各写一套** CodeMirror theme，而是只写一套、颜色全部取
 * `var(--*)`（见 themes.css）。好处有两条：
 * 1. 换肤时编辑器不需要 reconfigure —— 变量一改，编辑器立刻跟着变，
 *    连「切主题时视图重建/闪烁」都不需要。
 * 2. 新增一个主题只需要在 themes.css 里加一段变量，编辑器自动适配，
 *    不会出现「新主题在编辑器里还是旧配色」这种遗漏。
 *
 * 深色主题不再依赖 @codemirror/theme-one-dark：oneDark 会把底色写死成
 * #282c34，与夜曲/夜间灰两套暗色主题不兼容，且浅色主题下若漏关就变成
 * 「编辑器黑、全站白」——这正是之前「深色无法全页面」的另一半原因。
 */
export const editorBaseTheme = EditorView.theme({
  "&": {
    backgroundColor: "var(--bg)",
    color: "var(--text)",
    fontSize: "var(--doc-size)",
    height: "100%",
  },
  ".cm-scroller": {
    fontFamily: "var(--font-doc)",
    lineHeight: "var(--doc-line-height)",
    overflowY: "auto",
  },
  ".cm-content": {
    caretColor: "var(--accent)",
    textAlign: "var(--doc-justify)" as "left",
  },
  "&.cm-focused": {
    outline: "none",
  },
  ".cm-cursor, .cm-dropCursor": {
    borderLeftColor: "var(--accent)",
    borderLeftWidth: "2px",
  },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection":
    {
      backgroundColor: "var(--accent-soft-3)",
    },
  // 不画当前行底色：Typora 也没有。正文行高 1.7、标题 32px，整行底色会被
  // 撑成一条很宽的色带，读起来像「选中了一段」。光标本身就是位置指示。
  ".cm-activeLine": {
    backgroundColor: "transparent",
  },
  ".cm-gutters": {
    backgroundColor: "var(--bg)",
    color: "var(--text-dim)",
    border: "none",
  },
  ".cm-activeLineGutter": {
    backgroundColor: "transparent",
    color: "var(--text-muted)",
  },
  ".cm-foldPlaceholder": {
    backgroundColor: "var(--bg-side)",
    border: "1px solid var(--border)",
    color: "var(--text-muted)",
  },
  ".cm-panels": {
    backgroundColor: "var(--bg-side)",
    color: "var(--text)",
    borderColor: "var(--border)",
  },
  ".cm-tooltip": {
    backgroundColor: "var(--bg-elevated)",
    border: "1px solid var(--border)",
    color: "var(--text)",
  },
  ".cm-tooltip-autocomplete > ul > li[aria-selected]": {
    backgroundColor: "var(--accent)",
    color: "var(--on-accent)",
  },
  ".cm-searchMatch": {
    backgroundColor: "var(--warn-bg)",
    outline: "1px solid var(--warn-border)",
  },
  ".cm-searchMatch.cm-searchMatch-selected": {
    backgroundColor: "var(--accent-border-soft)",
  },
  // 搜索面板：CodeMirror 默认样式是「灰色工具条 + 系统按钮」，与整套主题不搭。
  // 全部改成卡片式，与右键菜单、大纲共用同一套圆角/边框/底色变量。
  ".cm-panels.cm-panels-top": {
    borderBottom: "1px solid var(--border)",
    backgroundColor: "var(--bg-side)",
  },
  ".cm-panel.cm-search": {
    display: "flex",
    flexWrap: "wrap",
    alignItems: "center",
    gap: "6px",
    position: "relative",
    // 右侧留出关闭按钮的位置，避免按钮压住「全部替换」
    padding: "8px 34px 8px 12px",
    backgroundColor: "var(--bg-side)",
    color: "var(--text)",
    fontFamily: "var(--font-ui)",
    fontSize: "12.5px",
    lineHeight: "1.6",
  },
  ".cm-panel.cm-search br": {
    // 换行只用来分隔「查找」与「替换」两区，高度交给 gap
    display: "none",
  },
  ".cm-panel.cm-search .cm-textfield": {
    height: "26px",
    padding: "0 8px",
    border: "1px solid var(--border)",
    borderRadius: "4px",
    backgroundColor: "var(--bg)",
    color: "var(--text)",
    fontFamily: "var(--font-ui)",
    fontSize: "12.5px",
    outline: "none",
  },
  ".cm-panel.cm-search .cm-textfield:focus": {
    borderColor: "var(--focus)",
  },
  ".cm-panel.cm-search .cm-button": {
    height: "26px",
    padding: "0 9px",
    border: "1px solid var(--border)",
    borderRadius: "4px",
    backgroundImage: "none",
    backgroundColor: "var(--bg)",
    color: "var(--text)",
    fontFamily: "var(--font-ui)",
    fontSize: "12.5px",
    cursor: "pointer",
  },
  ".cm-panel.cm-search .cm-button:hover": {
    backgroundColor: "var(--accent-bg)",
    color: "var(--accent-text)",
  },
  ".cm-panel.cm-search .cm-button:active": {
    backgroundColor: "var(--accent-border-soft)",
  },
  ".cm-panel.cm-search label": {
    display: "inline-flex",
    alignItems: "center",
    gap: "4px",
    color: "var(--text-muted)",
    fontSize: "12px",
    cursor: "pointer",
    whiteSpace: "nowrap",
  },
  ".cm-panel.cm-search label input[type=checkbox]": {
    accentColor: "var(--focus)",
    cursor: "pointer",
  },
  // 右上角的 ×：默认是裸文本，给一个可点区域
  ".cm-panel.cm-search [name=close]": {
    position: "absolute",
    top: "6px",
    right: "8px",
    width: "22px",
    height: "22px",
    padding: "0",
    border: "none",
    borderRadius: "4px",
    backgroundColor: "transparent",
    color: "var(--text-muted)",
    fontSize: "16px",
    lineHeight: "1",
    cursor: "pointer",
  },
  ".cm-panel.cm-search [name=close]:hover": {
    backgroundColor: "var(--accent-bg)",
    color: "var(--accent-text)",
  },
  ".cm-placeholder": {
    color: "var(--text-dim)",
  },
});

/**
 * 语法高亮：同样全走变量。
 * 标题用强调色、代码用暖色、链接用强调色、标记符压暗 —— 与 Typora 各主题的
 * 观感一致（Typora 的标题也是跟随主题主色，而不是固定蓝）。
 */
export const editorHighlightStyle = HighlightStyle.define([
  { tag: tags.heading1, color: "var(--accent)", fontWeight: "700" },
  { tag: tags.heading2, color: "var(--accent)", fontWeight: "700" },
  { tag: tags.heading3, color: "var(--accent)", fontWeight: "600" },
  { tag: [tags.heading4, tags.heading5, tags.heading6], color: "var(--text)", fontWeight: "600" },
  { tag: tags.strong, color: "var(--text)", fontWeight: "700" },
  { tag: tags.emphasis, color: "var(--text)", fontStyle: "italic" },
  { tag: tags.strikethrough, color: "var(--text-dim)", textDecoration: "line-through" },
  { tag: [tags.link, tags.url], color: "var(--accent)", textDecoration: "underline" },
  { tag: tags.quote, color: "var(--text-muted)", fontStyle: "italic" },
  { tag: [tags.monospace], color: "var(--warn)", fontFamily: "var(--font-mono)" },
  { tag: [tags.keyword, tags.operatorKeyword], color: "var(--accent-text)" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--ok)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--warn)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "var(--text-dim)", fontStyle: "italic" },
  { tag: [tags.function(tags.variableName), tags.function(tags.propertyName)], color: "var(--accent)" },
  { tag: [tags.typeName, tags.className, tags.namespace], color: "var(--ok)" },
  { tag: [tags.propertyName, tags.attributeName], color: "var(--accent-text)" },
  { tag: tags.tagName, color: "var(--danger)" },
  { tag: [tags.processingInstruction, tags.meta], color: "var(--text-dim)" },
  { tag: tags.invalid, color: "var(--danger)", textDecoration: "underline wavy" },
  { tag: tags.contentSeparator, color: "var(--text-dim)" },
]);

/** 编辑器用到的整套外观扩展 */
export const editorAppearance = [editorBaseTheme, syntaxHighlighting(editorHighlightStyle)];
