/**
 * 表格的原地编辑视图（Typora 式）。
 *
 * 为什么不沿用「光标进表格就退回源码」：那条路在编辑时会把整张表打回
 * `| --- | --- |` 的原始行，列宽全靠等宽字体硬撑，中英混排必然错位——
 * 也就是「一编辑就变丑」。Typora 的做法相反：表格永远是真表格，
 * 只有被点中的那个单元格露出它的 Markdown 原文。
 *
 * 实现要点：
 * - 整块用 `Decoration.replace` 换成 `<table>`，单元格 `contenteditable`。
 * - 静止时单元格显示渲染后的行内 Markdown（粗体、行内代码、链接真的生效）。
 * - 获得焦点时该格切回原文（用户改的是 Markdown 语法本身），失焦时写回文档。
 * - `updateDOM` 原地打补丁：写回引发的装饰重建不会替换表格 DOM，
 *   所以「改完一格去点另一格」不会因为整表重绘而丢掉这次点击。
 *
 * 位置失效问题（关键）：单元格内容一变，同一行后面各列的字符偏移就全变了。
 * 因此**不能**在建 DOM 时把 `from/to` 闭包留存——改完 A 格再去点 B 格，
 * B 格拿着的还是旧偏移，写回就会把内容插到错地方。
 * 这里改为只记住「行号 + 列号」，提交时重新解析该行取当前区间。
 * 单元格里不允许出现换行（粘贴的一并压成空格），所以行号不会因编辑而漂移。
 */
import { EditorSelection, type Text } from "@codemirror/state";
import { WidgetType, type EditorView } from "@codemirror/view";
// 带 `.ts` 后缀：这个模块要被 `node --experimental-strip-types` 直接跑
// （scripts/table-widget.test.mts），Node 的 ESM 解析不认无后缀的相对导入。
// tsconfig 已开 allowImportingTsExtensions，Vite 也照常解析，不影响打包。
import { tableAddColumn, tableAddRow } from "./tableCommands.ts";

/** 单元格在文档里的位置，以及它的原始 Markdown 文本。 */
export interface CellRange {
  from: number;
  to: number;
  raw: string;
}

/** 一行表格的解析结果。 */
export interface RowData {
  /** 整行文本（含首尾竖线），用于变更检测 */
  text: string;
  /** 该行在文档中的行号（1 起）；提交时按它重新定位 */
  lineNumber: number;
  cells: CellRange[];
}

/**
 * 拆出一行里每个单元格的文档区间。
 *
 * 只按未转义的 `|` 切分——`\|` 在 Markdown 表格里表示字面竖线，
 * 遇 `\|` 跳过，避免把转义竖线当成列分隔。
 */
export function cellRanges(text: string, lineFrom: number): CellRange[] {
  const pipes: number[] = [];
  for (let i = 0; i < text.length; i += 1) {
    if (text[i] === "\\") {
      i += 1;
      continue;
    }
    if (text[i] === "|") pipes.push(i);
  }
  if (pipes.length < 2) return [];

  const out: CellRange[] = [];
  for (let i = 0; i < pipes.length - 1; i += 1) {
    let s = pipes[i] + 1;
    let e = pipes[i + 1];
    while (s < e && text[s] === " ") s += 1;
    while (e > s && text[e - 1] === " ") e -= 1;
    out.push({ from: lineFrom + s, to: lineFrom + e, raw: text.slice(s, e) });
  }
  return out;
}

/** 把一行表格解析成 RowData。 */
export function parseRow(doc: Text, lineNumber: number): RowData {
  const line = doc.line(lineNumber);
  return {
    text: line.text,
    lineNumber,
    cells: cellRanges(line.text, line.from),
  };
}

/** 行内 Markdown 渲染器，由装饰器模块注入（避免循环依赖）。 */
export type InlineRenderer = (text: string) => string;

export interface TableWidgetOptions {
  rows: RowData[];
  aligns: ("left" | "center" | "right" | null)[];
  /** 表头行数，Markdown 恒为 1 */
  headerRows: number;
  renderInline: InlineRenderer;
  /** 表格起始偏移，Tab 走到表尾时把光标送回这里 */
  blockFrom: number;
}

/** 挂在表格外层 div 上的共享状态，随重建刷新，供各单元格读取最新行数据。 */
interface LiveRows {
  rows: RowData[];
}

const LIVE = "__noteTableRows";
/** 挂在 wrap 上的「重算插入条位置」函数；`updateDOM` 复用时靠它刷新 */
const GUTTER = "__noteTableGutter";

/**
 * 转发右键事件时，把「命中的格子在文档里的位置」挂在事件对象上。
 *
 * `MouseEvent` 没有这条信息，也不能改它的只读字段，所以借一个自己的
 * 属性名传递；接收方（`MarkdownEditor` 的 contextmenu 处理器）读同一个常量。
 * 用 Symbol 会让 `dispatchEvent` 之外的取值路径更绕，字符串键够用且可调试。
 */
export const TABLE_CONTEXT_POS = "__noteTableContextPos";

export class TableWidget extends WidgetType {
  // 不写参数属性：Node 的 strip-only 模式（测试脚本用它直接跑 .ts）不支持
  readonly opts: TableWidgetOptions;

  constructor(opts: TableWidgetOptions) {
    super();
    this.opts = opts;
  }

  eq(other: TableWidget): boolean {
    // 只比内容：选区变化引起的重建要复用 DOM，否则点一下单元格就整表重绘
    return (
      JSON.stringify(other.opts.rows.map((r) => r.text)) ===
        JSON.stringify(this.opts.rows.map((r) => r.text)) &&
      JSON.stringify(other.opts.aligns) === JSON.stringify(this.opts.aligns) &&
      other.opts.headerRows === this.opts.headerRows
    );
  }

  toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = "cm-md-tableview";
    (wrap as unknown as Record<string, LiveRows>)[LIVE] = { rows: this.opts.rows };

    // 表格套一层滚动容器，悬浮插入条放在它**外面**。
    //
    // 为什么必须分层：插入条是绝对定位的圆钮，靠 `translate(-50%, -50%)` 骑在
    // 单元格边缘上，天然要向两侧各探出 9px。如果它们和表格共用同一个
    // `overflow-x: auto` 容器，这 9px 就会被算进 scrollWidth——实测
    // client=966 / scroll=975 / table=946，表格本身一行都没超，表下面却
    // 硬生生多出一条横向滚动条，每张表都有。
    // 分开之后，超宽时只有表格在滚动层里滚，按钮层不参与滚动区计算。
    const scroller = document.createElement("div");
    scroller.className = "cm-md-tbl-scroll";
    scroller.appendChild(this.buildTable(view, wrap));
    wrap.appendChild(scroller);
    this.attachGutters(view, wrap, scroller);

    // 右键菜单要能作用到表格上。
    // `ignoreEvent()` 返回 true 之后，CodeMirror 的 `eventBelongsToEditor` 会判定
    // 事件不属于编辑器，`domEventHandlers` 里那个 contextmenu 根本收不到；
    // 所以这里拦下事件，再把坐标转交给编辑器——转交时 target 就是 contentDOM，
    // 归属判断放行，`posAtCoords` 才能算出「光标在表里」。
    wrap.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      // 正在编辑的格子先落定，菜单里的「插入行」才会作用在最新的表格上
      wrap.querySelector<HTMLElement>(".cm-md-cell-editing")?.blur();

      // 把「点的是哪一格」一并带出去。
      //
      // 不能指望接收方自己用 `posAtCoords` 算：表格是整块 replace 饰件，
      // 坐标落在这块 DOM 上时 `posAtCoords` 只能返回饰件的起点 —— 也就是
      // 表头行。于是右键任何一格都会被当成「光标在表头」，`tableDeleteRow`
      // 这类命令按设计拒绝表头，菜单项点了没反应，看起来像坏了。
      // 这里从命中的 `<td>/<th>` 反查它在文档里的位置，随事件交出去。
      const cellEl = (e.target as HTMLElement | null)?.closest?.("[data-row][data-col]");
      let pos: number | null = null;
      if (cellEl) {
        const r = Number(cellEl.getAttribute("data-row"));
        const c = Number(cellEl.getAttribute("data-col"));
        const live = (wrap as unknown as Record<string, LiveRows>)[LIVE];
        pos = live?.rows[r]?.cells[c]?.from ?? null;
      }

      const forwarded = new MouseEvent("contextmenu", {
        bubbles: true,
        cancelable: true,
        clientX: e.clientX,
        clientY: e.clientY,
      });
      if (pos !== null) {
        (forwarded as unknown as Record<string, number>)[TABLE_CONTEXT_POS] = pos;
      }
      view.contentDOM.dispatchEvent(forwarded);
    });

    return wrap;
  }

  /**
   * 原地更新已有表格，而不是整块重绘。
   *
   * 只有行列数没变时才走这条路：加行/加列要重建结构，交给默认的重绘更稳。
   * 返回 true 表示「已处理」，CodeMirror 会保留这个 DOM 节点及其焦点。
   */
  updateDOM(dom: HTMLElement, view: EditorView): boolean {
    void view;
    // `toDOM` 之后 wrap 的第一个子节点是滚动层，表格在它里面
    const table = dom.querySelector("table") as HTMLTableElement | null;
    if (!table) return false;
    const trs = Array.from(table.rows);
    if (trs.length !== this.opts.rows.length) return false;
    for (let r = 0; r < trs.length; r += 1) {
      if (trs[r].cells.length !== this.opts.rows[r].cells.length) return false;
    }

    // 先把最新的行数据换进共享状态：正在编辑的格子提交时要按它重新定位
    (dom as unknown as Record<string, LiveRows>)[LIVE] = { rows: this.opts.rows };

    trs.forEach((tr, r) => {
      Array.from(tr.cells).forEach((cell, c) => {
        if (cell.classList.contains("cm-md-cell-editing")) {
          // 正在编辑的格子不覆盖：用户光标在里面，内容正由他自己改
          return;
        }
        this.paint(cell, this.opts.rows[r].cells[c]?.raw ?? "");
      });
    });

    // 插入条是按像素位置贴上去的：改了单元格内容，列宽和行高都会变，
    // 不重算就会有一排 `+` 浮在错误的位置上。这里同步刷新一次。
    const refresh = (dom as unknown as Record<string, unknown>)[GUTTER];
    if (typeof refresh === "function") (refresh as () => void)();
    return true;
  }

  /** 建表，并把每个单元格的行为挂上。 */
  private buildTable(view: EditorView, wrap: HTMLElement): HTMLTableElement {
    const { rows, aligns, headerRows } = this.opts;
    const table = document.createElement("table");
    const thead = document.createElement("thead");
    const tbody = document.createElement("tbody");

    rows.forEach((row, rowIndex) => {
      const tr = document.createElement("tr");
      const isHead = rowIndex < headerRows;
      row.cells.forEach((cell, colIndex) => {
        const c = document.createElement(isHead ? "th" : "td");
        c.dataset.row = String(rowIndex);
        c.dataset.col = String(colIndex);
        c.contentEditable = "true";
        c.spellcheck = false;

        this.paint(c, cell.raw);
        const align = aligns[colIndex];
        if (align) c.style.textAlign = align;

        c.addEventListener("focus", () => {
          const live = (wrap as unknown as Record<string, LiveRows>)[LIVE];
          const raw = live?.rows[rowIndex]?.cells[colIndex]?.raw ?? cell.raw;
          c.classList.add("cm-md-cell-editing");
          // 露出 Markdown 原文：用户改的是语法本身
          c.textContent = raw;
          placeCaretAtEnd(c);
          // 同步 CM 选区：右键表格菜单、Tab 跳格都依赖「光标在表里」
          const pos = Math.min(cell.from, view.state.doc.length);
          if (view.state.selection.main.head !== pos) {
            view.dispatch({ selection: EditorSelection.cursor(pos) });
          }
        });

        c.addEventListener("blur", () => {
          c.classList.remove("cm-md-cell-editing");
          const next = sanitize(c.textContent ?? "");
          // 先画回渲染态，再提交文档变更：
          // 提交会触发装饰重建，此时 DOM 已经稳定，updateDOM 不会再洗掉它
          this.paint(c, next);
          commit(view, wrap, rowIndex, colIndex, next);
        });

        c.addEventListener("keydown", (e) => {
          if (e.key === "Tab") {
            e.preventDefault();
            const target = this.neighbour(c, e.shiftKey ? -1 : 1);
            if (target) {
              // 先失焦触发提交，再聚焦下一格；提交重建后 updateDOM 会保住 DOM
              c.blur();
              target.focus();
            } else if (!e.shiftKey && isLastCell(c)) {
              // 末尾格再按 Tab：照 Typora 的习惯往下补一行，
              // 并把焦点送进新行首格——否则用户「录到表尾」就断了
              c.blur();
              this.appendRow(view);
            } else {
              // 反向退到表头之前 / 其他位置：把光标交给正文
              c.blur();
              const pos = Math.min(this.opts.blockFrom, view.state.doc.length);
              view.dispatch({ selection: EditorSelection.cursor(pos) });
              view.focus();
            }
            return;
          }
          if (e.key === "Enter" && !e.shiftKey) {
            // 单元格里回车默认会插 <br>，对 Markdown 表格毫无意义；
            // 改成「提交并聚焦下一行同一列」，符合表格纵向录入的习惯。
            e.preventDefault();
            const target = this.vertical(c, 1);
            if (target) {
              c.blur();
              target.focus();
            } else {
              c.blur();
            }
            return;
          }
          if (e.key === "Escape") {
            e.preventDefault();
            // 放弃本次修改：恢复原文再失焦，不产生文档变更
            const live = (wrap as unknown as Record<string, LiveRows>)[LIVE];
            c.textContent = live?.rows[rowIndex]?.cells[colIndex]?.raw ?? cell.raw;
            c.classList.remove("cm-md-cell-editing");
            c.blur();
            view.focus();
          }
        });

        tr.appendChild(c);
      });
      (isHead ? thead : tbody).appendChild(tr);
    });

    if (thead.childElementCount) table.appendChild(thead);
    if (tbody.childElementCount) table.appendChild(tbody);
    return table;
  }

  /** 把单元格内容画成「渲染态」。 */
  private paint(el: HTMLElement, raw: string): void {
    if (!raw.trim()) {
      el.textContent = "";
      el.classList.add("cm-md-cell-empty");
      return;
    }
    el.classList.remove("cm-md-cell-empty");
    el.innerHTML = this.opts.renderInline(raw);
  }

  /** Tab 跳格：按视觉顺序（行优先）找相邻单元格。 */
  private neighbour(cell: HTMLElement, dir: number): HTMLElement | null {
    const table = cell.closest("table");
    if (!table) return null;
    const all = Array.from(table.querySelectorAll<HTMLElement>("th, td"));
    const idx = all.indexOf(cell);
    return idx < 0 ? null : (all[idx + dir] ?? null);
  }

  /** 上下移动：保持列不变，换到相邻行。 */
  private vertical(cell: HTMLElement, dir: number): HTMLElement | null {
    const row = Number(cell.dataset.row);
    const col = Number(cell.dataset.col);
    const table = cell.closest("table");
    if (!table) return null;
    return table.querySelector<HTMLElement>(
      `[data-row="${row + dir}"][data-col="${col}"]`,
    );
  }

  /**
   * 在表尾追加一行，并把焦点送进新行的第一格。
   *
   * 追加靠改文档实现（和右键菜单的「下方插入行」走同一条路），
   * 这样撤销栈里是可预期的。加行会让 CodeMirror 换掉整个 widget DOM，
   * 旧 wrap 连同格子一起作废，所以焦点只能在重建之后、从 view 上重新查。
   */
  private appendRow(view: EditorView): void {
    const { rows, blockFrom } = this.opts;
    const cols = Math.max(1, rows[rows.length - 1]?.cells.length ?? 1);
    const line = "|" + Array.from({ length: cols }, () => "   ").join("|") + "|";
    const at = Math.min(blockFrom, view.state.doc.length);
    const rowIndex = rows.length;
    view.dispatch({ changes: { from: at, insert: "\n" + line } });

    // 装饰更新发生在 dispatch 之后（可能下一帧）。rAF 在后台标签页里不跑，
    // 所以两条路都挂上：谁先看到新格谁聚焦，重复聚焦无副作用。
    const row = String(rowIndex);
    const take = () => {
      const cells = view.contentDOM.querySelectorAll<HTMLElement>(
        `.cm-md-tableview [data-row="${row}"][data-col="0"]`,
      );
      const cell = cells[cells.length - 1];
      if (cell && document.activeElement !== cell) cell.focus();
    };
    requestAnimationFrame(take);
    window.setTimeout(take, 16);
    window.setTimeout(take, 80);
  }

  ignoreEvent(): boolean {
    // 单元格的点击/输入由 widget 自己处理，不让编辑器抢去定位光标
    return true;
  }

  /**
   * 表格的悬浮插入条：行/列增删的可见入口。
   *
   * 为什么是「悬浮」而不是常驻工具条：
   * 常驻工具条会占掉一行高度，让鼠标进出表格时块高度变化，整篇内容的点击
   * 坐标随之漂移——那正是 §28.4 花力气消除的问题。悬浮层 `position: absolute`
   * 且默认透明，完全不参与布局，高度恒定。
   *
   * 为什么定位要等一帧：`toDOM()` 返回时节点还没进 DOM，此时
   * `getBoundingClientRect()` 全是 0，按它算出来的偏移会把按钮堆在左上角。
   * CodeMirror 在 `toDOM()` 返回后同步插入节点，所以 rAF 里测量是安全的。
   */
  private attachGutters(view: EditorView, wrap: HTMLElement, scroller: HTMLElement): void {
    const table = scroller.querySelector("table");
    if (!table) return;

    const colBar = document.createElement("div");
    colBar.className = "cm-md-tbl-colbar";
    const rowBar = document.createElement("div");
    rowBar.className = "cm-md-tbl-rowbar";
    wrap.appendChild(colBar);
    wrap.appendChild(rowBar);

    const place = () => {
      // 节点可能已被回收（滚动出视口），别往孤儿节点上画
      if (!wrap.isConnected) return;
      const base = wrap.getBoundingClientRect();

      // ---- 列：每个表头格右边缘加一列 ----
      colBar.textContent = "";
      const headCells = Array.from(
        (wrap.querySelector("thead tr:last-child") as HTMLTableRowElement | null)?.children ?? []
      );
      headCells.forEach((cell, colIndex) => {
        const r = (cell as HTMLElement).getBoundingClientRect();
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "cm-md-tbl-plus";
        btn.textContent = "+";
        btn.title = `在第 ${colIndex + 1} 列右侧插入一列`;
        btn.dataset.col = String(colIndex);
        btn.style.left = `${r.right - base.left}px`;
        btn.style.top = `${r.top - base.top + r.height / 2}px`;
        colBar.appendChild(btn);
      });

      // ---- 行：每个数据行左边缘下侧加一行 ----
      rowBar.textContent = "";
      const bodyRows = Array.from(wrap.querySelectorAll("tbody tr"));
      // 表头行数从 DOM 数，不用 `this.opts.headerRows`：后者在 updateDOM 复用
      // 之后仍是旧实例的闭包值。DOM 是当下真实的那个。
      const headerRows = wrap.querySelectorAll("thead tr").length;
      bodyRows.forEach((tr, i) => {
        const r = (tr as HTMLElement).getBoundingClientRect();
        // 数据行下标 + 表头行数 = 文档里的行序号
        const rowIndex = i + headerRows;
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "cm-md-tbl-plus";
        btn.textContent = "+";
        btn.title = `在第 ${rowIndex + 1} 行下方插入一行`;
        btn.dataset.row = String(rowIndex);
        btn.style.left = `${r.left - base.left}px`;
        btn.style.top = `${r.bottom - base.top}px`;
        rowBar.appendChild(btn);
      });
    };

    requestAnimationFrame(place);
    // 记到 wrap 上，`updateDOM` 复用这个 DOM 时可以再调一次重新贴合
    (wrap as unknown as Record<string, unknown>)[GUTTER] = place;

    // 所有 `+` 共用一条事件。点击会让正在编辑的格子 blur，
    // 但 blur 的提交是异步的，所以先手动落定，保证命令读到的是最新表格。
    wrap.addEventListener("mousedown", (e) => {
      const plus = (e.target as HTMLElement).closest<HTMLElement>(".cm-md-tbl-plus");
      if (!plus) return;
      // 不拦 mousedown，点击会先把光标塞进表格，随后 widget 被重建、按钮消失
      e.preventDefault();
      e.stopPropagation();
    });

    wrap.addEventListener("click", (e) => {
      const plus = (e.target as HTMLElement).closest<HTMLElement>(".cm-md-tbl-plus");
      if (!plus) return;
      e.preventDefault();
      e.stopPropagation();
      commitActiveCell(view);

      const rowAttr = plus.dataset.row;
      const colAttr = plus.dataset.col;
      // 命令按「光标所在行列」决定动哪一行/列，所以先把选区挪过去。
      // 用单元格在文档里的真实偏移，而不是自己数竖线：转义竖线 `\|` 会让计数错位。
      //
      // 读 LIVE 而不是 `this.opts`：`updateDOM` 复用 DOM 时，本处理器是创建它的
      // 那个旧实例的闭包，`this.opts` 停留在上一次的表格内容，用它定位会算到错的行。
      const live = (wrap as unknown as Record<string, LiveRows>)[LIVE];
      const rows = live?.rows ?? this.opts.rows;
      // 表头行数同理按 DOM 数，别用可能过期的 `this.opts.headerRows`
      const headCount = wrap.querySelectorAll("thead tr").length;
      const target =
        colAttr !== undefined
          ? rows[headCount - 1]?.cells[Number(colAttr)] ?? rows[rows.length - 1]?.cells[Number(colAttr)]
          : rows[Number(rowAttr) + 1]?.cells[0] ?? rows[rows.length - 1]?.cells[0];
      if (!target) return;
      const pos = Math.min(target.from, view.state.doc.length);
      view.dispatch({ selection: EditorSelection.cursor(pos) });
      if (colAttr !== undefined) tableAddColumn("right")(view);
      else tableAddRow("below")(view);
    });
  }
}

/** 光标放到元素末尾（focus 后默认可能全选，末尾更符合续写直觉）。 */
function placeCaretAtEnd(el: HTMLElement): void {
  const sel = window.getSelection();
  if (!sel) return;
  const range = document.createRange();
  range.selectNodeContents(el);
  range.collapse(false);
  sel.removeAllRanges();
  sel.addRange(range);
}

/** 是否整张表的最后一个单元格（按视觉顺序）。 */
function isLastCell(cell: HTMLElement): boolean {
  const table = cell.closest("table");
  if (!table) return false;
  const all = table.querySelectorAll<HTMLElement>("th, td");
  return all[all.length - 1] === cell;
}

/**
 * 单元格文本消毒。
 *
 * 换行会把表格一行拆成两行、直接破坏结构，粘贴带进来的 `<br>`/`\n` 一律压成空格；
 * 竖线同理——未转义的 `|` 会被当成列分隔，这里转义掉。
 */
function sanitize(text: string): string {
  return text
    .replace(/\r?\n+/g, " ")
    .replace(/\u00a0/g, " ")
    .trim();
}

/**
 * 把单元格的新文本写回文档。
 *
 * 位置按「行号 + 列号」当场重新解析：同一行前面的格子改过之后，
 * 后面的偏移会整体移动，用建 DOM 时记下的偏移会把内容插错地方。
 */
function commit(
  view: EditorView,
  wrap: HTMLElement,
  rowIndex: number,
  colIndex: number,
  next: string,
): void {
  const live = (wrap as unknown as Record<string, LiveRows>)[LIVE];
  const liveRow = live?.rows[rowIndex];
  if (!liveRow) return;

  // 行号仍指向同一行时才是同一格；文档结构变了就放弃这次写入，宁可不改也不写错
  if (liveRow.lineNumber > view.state.doc.lines) return;
  const line = view.state.doc.line(liveRow.lineNumber);
  const fresh = cellRanges(line.text, line.from);
  const cell = fresh[colIndex];
  if (!cell) return;
  if (next === cell.raw) return;

  const insert = next.replace(/\|/g, "\\|");
  view.dispatch({ changes: { from: cell.from, to: cell.to, insert } });
}

/** 外部（右键菜单等）需要提交当前编辑格时调用。 */
export function commitActiveCell(view: EditorView): void {
  view.dom.querySelector<HTMLElement>(".cm-md-cell-editing")?.blur();
}
