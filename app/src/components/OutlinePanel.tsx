import { useMemo, useState } from "react";
import { buildHeadingTree, extractHeadings, type HeadingNode } from "./outline";

/**
 * 左侧大纲（标题导航）。
 *
 * 数据直接从当前正文里即时解析，不落索引、不查数据库 ——
 * 一是标题随时会被编辑，跟着正文算永远是最新的；
 * 二是复用同一份文本，与编辑器看到的内容保证一致。
 *
 * 两个设计取舍：
 * 1. 大纲与文件列表共用左栏，用「文件 / 大纲」两个标签页切换。之前是把大纲
 *    挤在文件列表下面固定占 42% 高，两栏都窄：文件多的要滚很久，标题多的也是，
 *    还互相抢空间。
 * 2. 大纲按层级可折叠。标题一多（几十个），一长条平铺下来反而找不到东西。
 */
export function OutlinePanel(props: {
  content: string;
  /** 当前光标的字符偏移，用于高亮「正在写的这一节」 */
  cursor: number;
  onJump: (offset: number) => void;
}) {
  const { content, cursor, onJump } = props;

  const nodes = useMemo(
    () => buildHeadingTree(extractHeadings(content), content.length),
    [content],
  );

  /** 已折叠的标题下标集合 */
  const [collapsed, setCollapsed] = useState<Set<number>>(() => new Set());

  // 当前所在小节 = 偏移量不超过光标的最后一个标题
  const activeIndex = useMemo(() => {
    let idx = -1;
    for (let i = 0; i < nodes.length; i += 1) {
      if (nodes[i].offset <= cursor) idx = i;
      else break;
    }
    return idx;
  }, [nodes, cursor]);

  /**
   * 可见行：从根往下走，遇到折叠的节点就不再深入它的子节点。
   * 用「深度」字段控制缩进，而不是靠 CSS 嵌套 —— 扁平渲染便于做键盘上下选择。
   */
  const visible = useMemo(() => {
    const out: { node: HeadingNode; index: number; depth: number }[] = [];
    const walk = (indices: number[], depth: number) => {
      for (const idx of indices) {
        const node = nodes[idx];
        out.push({ node, index: idx, depth });
        if (node.children.length > 0 && !collapsed.has(idx)) {
          walk(node.children, depth + 1);
        }
      }
    };
    const roots: number[] = [];
    // 子节点集合先算一遍：逐个 some 是 O(n²)，标题上千时会明显卡顿
    const isChild = new Set<number>();
    for (const n of nodes) for (const c of n.children) isChild.add(c);
    for (let i = 0; i < nodes.length; i += 1) {
      if (!isChild.has(i)) roots.push(i);
    }
    walk(roots, 0);
    return out;
  }, [nodes, collapsed]);

  const toggle = (index: number) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  };

  if (nodes.length === 0) {
    return (
      <div className="outline-panel">
        <p className="outline-empty">
          还没有标题。用 <code># 标题</code> 或 Ctrl+1..6 加一个。
        </p>
      </div>
    );
  }

  return (
    <div className="outline-panel">
      <ul className="outline-list">
        {visible.map(({ node, index, depth }) => {
          const hasChildren = node.children.length > 0;
          const isCollapsed = collapsed.has(index);
          return (
            <li
              key={`${node.line}:${index}`}
              className={index === activeIndex ? "active" : ""}
              style={{ paddingLeft: 6 + depth * 12 }}
              onClick={() => onJump(node.offset)}
              title={node.text || "（空标题）"}
            >
              {hasChildren ? (
                <button
                  type="button"
                  className={`outline-toggle${isCollapsed ? " collapsed" : ""}`}
                  title={isCollapsed ? "展开这一节" : "折叠这一节"}
                  onClick={(e) => {
                    // 只折叠，不跳转：点文字才是跳转
                    e.stopPropagation();
                    toggle(index);
                  }}
                >
                  <span className="outline-caret" />
                </button>
              ) : (
                <span className="outline-toggle outline-toggle-empty" />
              )}
              <span className="outline-text">{node.text || "（空标题）"}</span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
