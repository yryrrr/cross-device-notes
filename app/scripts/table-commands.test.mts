/**
 * 表格命令自测：增删行列、移动行列、删整表。
 *
 * 命令的签名是 `(view: EditorView) => boolean`，但真正用到的只有
 * `view.state`（读文档和选区）、`view.dispatch`（提交变更）、`view.focus`。
 * 所以这里用一个假的 view 接住 dispatch 的 changes，自己把文本改上去再比对 ——
 * 不需要 DOM，也就不需要 jsdom。
 *
 * 跑法：
 *   node --experimental-strip-types scripts/table-commands.test.mts
 */
import { EditorSelection, EditorState } from "@codemirror/state";
import {
  tableAddColumn,
  tableAddRow,
  tableDeleteColumn,
  tableDeleteRow,
  tableDeleteTable,
  tableMoveColumn,
  tableMoveRow,
} from "../src/components/tableCommands.ts";

let failed = 0;
function check(name: string, actual: unknown, expected: unknown): void {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a === e) {
    console.log(`  ok   ${name}`);
  } else {
    failed += 1;
    console.log(`  FAIL ${name}\n       期望 ${e}\n       实际 ${a}`);
  }
}

interface FakeView {
  state: EditorState;
  dispatch: (spec: {
    changes?: { from: number; to: number; insert: string };
    selection?: unknown;
  }) => void;
  focus: () => void;
  /** dispatch 之后的最新文本 */
  text: string;
}

/**
 * 造一个假 view：光标放在第 `caretLine` 行第 `caretCol` 个字符处。
 * `changes` 只做「整段替换」——表格命令都是单个 changes，够用。
 */
function makeView(doc: string, caretLine = 0, caretCol = 0): FakeView {
  const lines = doc.split("\n");
  let pos = 0;
  for (let i = 0; i < caretLine; i++) pos += lines[i].length + 1;
  pos = Math.min(pos + caretCol, doc.length);

  let state = EditorState.create({
    doc,
    selection: EditorSelection.cursor(pos),
  });

  const view: FakeView = {
    get state() {
      return state;
    },
    text: doc,
    dispatch(spec) {
      if (spec.changes) {
        const { from, to, insert } = spec.changes;
        const next = state.doc.sliceString(0, from) + insert + state.doc.sliceString(to);
        const head = Math.min(
          typeof spec.selection === "object" && spec.selection !== null
            ? ((spec.selection as { main: { head: number } }).main?.head ?? from)
            : from,
          next.length,
        );
        state = EditorState.create({
          doc: next,
          selection: EditorSelection.cursor(head),
        });
        view.text = next;
      }
    },
    focus() {},
  };
  return view;
}

const TABLE = [
  "| 语言 | 用途 |",
  "| --- | --- |",
  "| Rust | 后端 |",
  "| TS | 前端 |",
].join("\n");

const asView = (v: FakeView) => v as unknown as Parameters<typeof tableAddRow>[0] extends (
  view: infer V
) => unknown
  ? V
  : never;

console.log("tableAddRow");

{
  // 光标在第 3 行（第二个数据行）的「TS」上，下方插一行
  const v = makeView(TABLE, 3, 3);
  tableAddRow("below")(asView(v));
  check(
    "下方插行：列数与原表一致",
    v.text.split("\n").length,
    5,
  );
  check("下方插行：新行插在光标行之后", v.text.split("\n")[4].includes("|"), true);
}

{
  const v = makeView(TABLE, 2, 3);
  tableAddRow("above")(asView(v));
  check("上方插行：行数 +1", v.text.split("\n").length, 5);
  check(
    "上方插行：新空行落在光标行之前",
    v.text.split("\n")[2].trim() === "|  |  |",
    true,
  );
}

console.log("tableDeleteRow");

{
  const v = makeView(TABLE, 3, 3);
  check("删数据行返回 true", tableDeleteRow(asView(v)), true);
  check("删数据行：行数 -1", v.text.split("\n").length, 3);
  check("删掉的是 TS 那行", v.text.includes("TS"), false);
}

{
  // 光标在表头：表头不能删
  const v = makeView(TABLE, 0, 3);
  check("表头不删", tableDeleteRow(asView(v)), false);
  check("表头不删：文本不变", v.text, TABLE);
}

{
  // 只剩表头 + 分隔行时还能删：删到只剩结构仍是一张合法空表
  const three = ["| a | b |", "| --- | --- |", "| 1 | 2 |"].join("\n");
  const v = makeView(three, 2, 3);
  check("删掉最后一个数据行", tableDeleteRow(asView(v)), true);
  check("剩下的是表头+分隔行", v.text.split("\n").length, 2);
  // 光标在表头时仍然拒绝
  const v2 = makeView(v.text, 0, 3);
  check("光标在表头时拒绝删除", tableDeleteRow(asView(v2)), false);
}

console.log("tableAddColumn");

{
  const v = makeView(TABLE, 3, 3);
  tableAddColumn("right")(asView(v));
  check("右侧插列：每行都多一列", v.text.split("\n").every((l) => (l.match(/\|/g) ?? []).length === 4), true);
  check("右侧插列：分隔行也补了", v.text.split("\n")[1].trim(), "| --- | --- | --- |");
}

{
  const v = makeView(TABLE, 3, 3);
  tableAddColumn("left")(asView(v));
  check("左侧插列：表头变成 3 格", (v.text.split("\n")[0].match(/\|/g) ?? []).length, 4);
}

console.log("tableDeleteColumn");

{
  const v = makeView(TABLE, 3, 3);
  check("删列返回 true", tableDeleteColumn(asView(v)), true);
  check("删列：每行少一列", (v.text.split("\n")[0].match(/\|/g) ?? []).length, 2);
}

{
  const single = "| 只有一列 |\n| --- |\n| x |";
  const v = makeView(single, 2, 3);
  check("只剩一列时拒绝删除", tableDeleteColumn(asView(v)), false);
}

console.log("tableMoveRow");

{
  // 光标在第一个数据行（下标 2），上移应该失败（不能越过表头/分隔行）
  const v = makeView(TABLE, 2, 3);
  check("第一个数据行不能上移", tableMoveRow("up")(asView(v)), false);
  check("失败时文本不变", v.text, TABLE);
}

{
  // 光标在最后一个数据行（下标 3），上移应成功并交换内容
  const v = makeView(TABLE, 3, 3);
  check("最后一行可以上移", tableMoveRow("up")(asView(v)), true);
  const lines = v.text.split("\n");
  check("上移后 Rust 与 TS 交换", [lines[2].includes("TS"), lines[3].includes("Rust")], [true, true]);
}

{
  const v = makeView(TABLE, 3, 3);
  check("最后一行不能下移", tableMoveRow("down")(asView(v)), false);
}

{
  const v = makeView(TABLE, 2, 3);
  tableMoveRow("down")(asView(v));
  const lines = v.text.split("\n");
  check("下移：第一行数据下移一位", [lines[2].includes("TS"), lines[3].includes("Rust")], [true, true]);
}

console.log("tableMoveColumn");

{
  const v = makeView(TABLE, 3, 3);
  check("第一列不能左移", tableMoveColumn("left")(asView(v)), false);
}

{
  // 光标要落在最后一列的内容上（「前端」的「前」，偏移 7）；
  // 偏移 3 落在第一列「TS」里，那样测的是第一列能右移，不是「最后一列不能右移」。
  const v = makeView(TABLE, 3, 7);
  check("最后一列不能右移", tableMoveColumn("right")(asView(v)), false);
}

{
  // 光标在第 1 列（「语言」/「Rust」那列），右移
  const v = makeView(TABLE, 3, 3);
  check("列右移成功", tableMoveColumn("right")(asView(v)), true);
  const lines = v.text.split("\n");
  check("表头列顺序交换", lines[0].indexOf("用途") < lines[0].indexOf("语言"), true);
  check("分隔行跟着换（对齐标记不留在原列）", lines[1].trim(), "| --- | --- |");
}

console.log("tableDeleteTable");

{
  const doc = "前言\n\n" + TABLE + "\n\n后记";
  const tableStart = doc.indexOf("| 语言");
  const v = makeView(doc, 3, 3);
  check("删整表返回 true", tableDeleteTable(asView(v)), true);
  check("表被删干净", v.text.includes("| 语言"), false);
  check("前后文都在", [v.text.includes("前言"), v.text.includes("后记")], [true, true]);
  check("不留下多余空行", v.text.includes("\n\n\n"), false);
  // 光标应落在原表格起始处附近
  check("光标落在原位置", Math.abs(v.state.selection.main.head - (tableStart - 1)) <= 2, true);
}

{
  // 整篇只有一张表：删完应该是空文档，且不剩前导换行
  const v = makeView(TABLE, 2, 3);
  tableDeleteTable(asView(v));
  check("删掉整篇唯一的表", v.text.trim(), "");
}

console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
