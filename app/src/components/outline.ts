/**
 * 从 Markdown 正文里抽取标题，用于左侧大纲导航。
 *
 * 只做一件简单的事：逐行扫 `#` 开头的 ATX 标题，跳过围栏代码块内部
 * （代码块里的 `# 注释` 不是标题）。setext 标题（`===` / `---` 下划线式）
 * 极少有人手写，这里不支持，否则要额外回溯上一行，代价与收益不成比例。
 */

export interface Heading {
  /** 1..6 */
  level: number;
  /** 去掉 `#` 与首尾空白后的标题文字 */
  text: string;
  /** 从 0 开始的行号 */
  line: number;
  /** 该行在正文中的字符偏移，用于让编辑器滚动定位 */
  offset: number;
}

/**
 * 标题子树的范围：`end` 是「最后一个后代标题行之前」的偏移，
 * 用来判断某个标题下面到底有没有内容、能不能折叠。
 */
export interface HeadingNode extends Heading {
  /** 直接子标题的下标 */
  children: number[];
  /** 该节覆盖的正文结束偏移（不含），用于折叠整节 */
  end: number;
}

const ATX = /^(#{1,6})[ \t]+(.*?)[ \t]*#*[ \t]*$/;
const FENCE = /^\s*(?:```|~~~)/;

/**
 * 抽取标题列表。顺序即文档顺序。
 * @param content Markdown 原文
 */
export function extractHeadings(content: string): Heading[] {
  const out: Heading[] = [];
  if (!content) return out;

  let offset = 0;
  let line = 0;
  let inFence = false;
  // 只用 \n 切分，避免 \r\n 时行号与 CodeMirror 的 LineNumber 不一致
  for (const raw of content.split("\n")) {
    const text = raw.endsWith("\r") ? raw.slice(0, -1) : raw;

    if (FENCE.test(text)) {
      inFence = !inFence;
      offset += raw.length + 1;
      line += 1;
      continue;
    }

    if (!inFence) {
      const m = ATX.exec(text);
      if (m) {
        const title = m[2].trim();
        // 允许空标题（`#` 后面什么都没写）：大纲里显示占位，仍然可点
        out.push({
          level: m[1].length,
          text: title,
          line,
          offset,
        });
      }
    }

    offset += raw.length + 1;
    line += 1;
  }
  return out;
}

/**
 * 把扁平的标题列表整理成树，并算出每一节的结束位置。
 *
 * 为什么要树：大纲要能按层级折叠。没有父子关系就只能一层层缩进，
 * 标题一多（几十个）整栏都是字，反而找不到东西。
 *
 * 算法：单调栈。每个新标题弹出所有「层级 >= 自己」的旧标题，栈顶就是父节点；
 * 弹栈的同时把父节点的 `end` 定为新标题的起点 —— 因为此时父节点的子树已经结束了。
 */
export function buildHeadingTree(headings: Heading[], docLength: number): HeadingNode[] {
  const nodes: HeadingNode[] = headings.map((h) => ({ ...h, children: [], end: docLength }));
  const roots: HeadingNode[] = [];
  const stack: number[] = [];

  for (let i = 0; i < nodes.length; i += 1) {
    const cur = nodes[i];
    while (stack.length > 0) {
      const topIdx = stack[stack.length - 1];
      if (nodes[topIdx].level >= cur.level) {
        // 栈顶这一节到此为止：它的子孙不可能再出现在更后面
        nodes[topIdx].end = cur.offset;
        stack.pop();
      } else {
        break;
      }
    }
    if (stack.length === 0) {
      roots.push(cur);
    } else {
      nodes[stack[stack.length - 1]].children.push(i);
    }
    stack.push(i);
  }

  return nodes;
}

/** 大纲缩进用的层级（超过 5 级一律按 5 级缩进，太深会把文字挤没） */
export function headingIndent(level: number): number {
  return Math.min(Math.max(level, 1), 5) - 1;
}
