/**
 * 搜索面板中文化。
 *
 * CodeMirror 的搜索面板文案全部通过 `EditorState.phrase()` 查表，
 * 默认回落到英文（Find / next / replace…）。这里注册一张中文表覆盖它，
 * 不改任何行为，只换文案 —— 面板 DOM 结构、快捷键、正则选项都不受影响。
 *
 * 键必须在 `@codemirror/search` 里**逐字一致**（区分大小写），
 * 这也是为什么单独集中在这个文件里，方便以后升级该包时对照。
 */
import { EditorState } from "@codemirror/state";

export const searchPhrases = EditorState.phrases.of({
  Find: "查找",
  Replace: "替换",
  next: "下一个",
  previous: "上一个",
  all: "全选",
  "match case": "区分大小写",
  regexp: "正则",
  "by word": "全词",
  replace: "替换",
  "replace all": "全部替换",
  close: "关闭",
  "Go to line": "跳转到行",
  go: "跳转",
  "current match": "当前匹配",
  "on line": "在第 $ 行",
});
