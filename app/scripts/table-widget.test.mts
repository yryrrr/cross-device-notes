/**
 * 表格 widget 的位置计算自测。
 *
 * 只测纯逻辑（不碰 DOM）：单元格区间的解析、补列、以及「改了一格之后
 * 下一格的位置要重新解析」这条最容易出错的性质。
 *
 * 跑法（node 不在 PATH，用运行时自带的）：
 *   node --experimental-strip-types scripts/table-widget.test.mts
 */
import { Text } from "@codemirror/state";
import { cellRanges, parseRow } from "../src/components/tableWidget.ts";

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

console.log("cellRanges");

// 标准行：首尾竖线、两侧空格
check(
  "拆出 3 格并去掉两侧空格",
  cellRanges("| 一期 | 停驶 | 175 |", 0).map((c) => c.raw),
  ["一期", "停驶", "175"],
);

// 偏移必须落在原文里，且 raw 与切片一致
const row = "| a | bb | ccc |";
const ranges = cellRanges(row, 100);
check("偏移能切回原文", ranges.map((c) => row.slice(c.from - 100, c.to - 100)), ["a", "bb", "ccc"]);

// 空单元格
check("空单元格保留", cellRanges("| a |  | c |", 0).map((c) => c.raw), ["a", "", "c"]);

// 转义的竖线不能当分隔符
check("\\| 不当分隔", cellRanges("| a\\|b | c |", 0).map((c) => c.raw), ["a\\|b", "c"]);

// 没有竖线就不是表格行
check("普通行返回空", cellRanges("普通文字", 0), []);

console.log("parseRow");

const doc = Text.of([
  "| 名称 | 数量 |",
  "| --- | ---: |",
  "| 停驶 | 175 |",
]);
const head = parseRow(doc, 1);
check("表头行号", head.lineNumber, 1);
check("表头单元格", head.cells.map((c) => c.raw), ["名称", "数量"]);

const body = parseRow(doc, 3);
check("数据行号", body.lineNumber, 3);
check("数据单元格", body.cells.map((c) => c.raw), ["停驶", "175"]);

// 关键性质：第一格变长后，第二格必须相应右移——所以提交时要重新解析
const before = cellRanges("| 停驶 | 175 |", 0);
const after = cellRanges("| 停驶车辆 | 175 |", 0);
check("首格变长后第二格位置右移", after[1].from - before[1].from, 2);

// 且用旧位置写回会插错地方（数字并进上一格、竖线丢失）：
// 这正是提交时必须按行号重新解析、而不是复用建 DOM 时偏移的原因
const changed = "| 停驶车辆 | 175 |";
const staleInsert =
  changed.slice(0, before[1].from) + "999" + changed.slice(before[1].to);
check("旧偏移写回得不到正确的第二格", staleInsert.includes("| 999 |"), false);

console.log(failed === 0 ? "\n全部通过" : `\n${failed} 项失败`);
process.exit(failed === 0 ? 0 : 1);
