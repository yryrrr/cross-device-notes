/**
 * 笔记库内的相对路径计算。
 *
 * 图片跟笔记走（`周报/50周.md` + `周报/50周.assets/a.png`），正文里要写的是
 * **相对笔记所在目录**的路径，同一个库移动位置也不会失效。插入附件时必须
 * 按打开这篇笔记的目录换算，不能直接写库内全路径。
 */

/** 统一成 `/` 分隔，去掉开头的 `./` 与重复斜杠 */
export function normalizeRel(p: string): string {
  return p.replace(/\\/g, "/").replace(/^\.\//, "").replace(/\/{2,}/g, "/");
}

/** `周报/50周.md` → `周报`；库根下的笔记返回空串 */
export function dirOfRel(notePath: string | null | undefined): string {
  if (!notePath) return "";
  const rel = normalizeRel(notePath);
  const slash = rel.lastIndexOf("/");
  return slash < 0 ? "" : rel.slice(0, slash);
}

/** `周报/50周.md` → `50周` */
export function stemOf(notePath: string | null | undefined): string {
  if (!notePath) return "";
  const base = normalizeRel(notePath).split("/").pop() ?? "";
  return base.replace(/\.md$/i, "");
}

/**
 * 把库内全路径 `target` 换算成相对笔记 `notePath` 所在目录的路径。
 *
 * 换算不出来（不在同一棵树里）时原样返回，让调用方至少写得出可读内容。
 * 例：note=`周报/50周.md`, target=`周报/50周.assets/a.png` → `./50周.assets/a.png`
 */
export function relFromNote(notePath: string | null | undefined, target: string): string {
  const t = normalizeRel(target);
  const base = dirOfRel(notePath);
  if (!base) return t;
  if (!t.startsWith(`${base}/`)) return t;
  return `./${t.slice(base.length + 1)}`;
}
