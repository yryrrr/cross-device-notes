/**
 * 代码块「输入即成形」。
 *
 * 要解决的问题：单独一行 ` ``` ` 在 Markdown 里就是「未闭合的围栏」，
 * 语法树立刻把**后面整篇文档**都算进这个 FencedCode 节点 ——
 * 正文全部变成代码块底色、后面的字也被当代码高亮，
 * 用户看到的就是「打三个反引号，下面全文都成代码块了」。
 *
 * 修法：打字停顿时把收尾围栏补上，让文档结构自动闭合。
 * 为什么等停顿而不是落字即补 —— 因为 ` ```java ` 是合法写法，
 * 第三个反引号落盘那一刻还分辨不出用户要不要写语言名。
 * 停顿 450ms 再判断：这时行内若已带语言名（` ```js `），说明是在开一个正常围栏，
 * 交给回车处理（smartEnter 本来就会补收尾）；只有光秃秃的 ` ``` ` 才立即闭合。
 *
 * 同样的「未闭合就吞全文」问题也出现在块级公式 `$$` 上，一并处理。
 */
import { EditorSelection, type EditorState, type Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";

/** 一行是不是围栏行；返回围栏字符与长度。 */
function fenceLine(text: string): { ch: string; len: number } | null {
  const m = /^(\s*)(`{3,}|~{3,})\s*$/.exec(text);
  if (!m) return null;
  return { ch: m[2][0], len: m[2].length };
}

/**
 * 扫描到 `text` 末尾时是否还有没闭合的围栏；返回其字符（null 表示全部闭合）。
 *
 * 逐行扫描而不是靠语法树：语法树在「刚打出 ```」这一刻自己就是不确定的
 * （它会把整篇算进块里），拿它判断会和现象互相印证，判不出错。
 */
export function openFenceOf(text: string): string | null {
  let open: string | null = null;
  for (const raw of text.split("\n")) {
    const m = /^(`{3,}|~{3,})/.exec(raw.trim());
    if (!m) continue;
    if (open === null) open = m[1][0];
    else if (open === m[1][0]) open = null;
  }
  return open;
}

/** 是否以未闭合的 `$$` 块级公式结尾。 */
function openMathOf(text: string): boolean {
  let count = 0;
  for (const raw of text.split("\n")) {
    if (/^\s*\$\$\s*$/.test(raw)) count += 1;
  }
  return count % 2 === 1;
}

interface Fix {
  at: number;
  insert: string;
  /** 插入后光标位置：停在开围栏行末，接着打语言名正好接在后面 */
  caret: number;
}

/**
 * 判断要不要补收尾，以及补在哪。
 *
 * 只在「文档最后一行是刚打出来的光秃秃开围栏」时动手。已经写了语言名、
 * 或者光标不在文末，一律不插手。
 */
function planFix(state: EditorState): Fix | null {
  const end = state.doc.length;
  const line = state.doc.lineAt(end);

  const fence = fenceLine(line.text);
  if (fence) {
    // 前面的内容必须已经全部闭合，否则说明用户在未闭合块内部又打围栏
    if (openFenceOf(state.sliceDoc(0, line.from)) !== null) return null;
    const closing = fence.ch.repeat(Math.max(3, fence.len));
    return { at: line.to, insert: `\n\n${closing}`, caret: line.to };
  }

  if (/^\s*\$\$\s*$/.test(line.text)) {
    if (openMathOf(state.sliceDoc(0, line.from))) return null;
    return { at: line.to, insert: "\n\n$$", caret: line.to };
  }

  return null;
}

/** 停顿多久之后认为用户「打完了围栏」 */
const IDLE_MS = 450;

export const codeFenceAutoClose: Extension = EditorView.updateListener.of((update) => {
  if (!update.docChanged) return;
  // 只响应用户打字；粘贴、撤销、格式化命令都不碰
  if (!update.transactions.some((tr) => tr.isUserEvent("input.type"))) return;

  const state = update.state;
  const sel = state.selection.main;
  if (!sel.empty) return;
  // 光标必须在文末最后一行行尾，否则用户在改中间内容
  const lastLine = state.doc.lineAt(state.doc.length);
  if (sel.head !== lastLine.to) return;

  const fix = planFix(state);
  if (!fix) return;

  const view = update.view;
  // 用定时器而不是微任务：给用户留出继续打语言名的时间（```js）
  view.dom.ownerDocument.defaultView?.clearTimeout(
    (view as unknown as { __fenceTimer?: number }).__fenceTimer,
  );
  const timer = view.dom.ownerDocument.defaultView?.setTimeout(() => {
    // 视图已销毁（切换笔记）时不再动文档：`view.destroyed` 是 private，
    // 用「是否还挂在 DOM 上」判断即可
    if (!view.dom.isConnected) return;
    const cur = view.state.selection.main;
    // 期间用户又改了光标/继续打字就不动，避免抢操作
    if (!cur.empty || cur.head !== fix.at) return;
    view.dispatch({
      changes: { from: fix.at, insert: fix.insert },
      selection: EditorSelection.cursor(fix.caret),
    });
  }, IDLE_MS);
  (view as unknown as { __fenceTimer?: number }).__fenceTimer = timer;
});
