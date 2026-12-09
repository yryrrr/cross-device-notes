# M13 开发计划：表格交互、手动保存、Typora 功能移植

> 文档定位：M13 里程碑的施工计划书，回答「这一轮做什么、按什么顺序做、怎么验」。
> 使用方式：开工前读 §1 目标与 §2 现状差距；写代码时按 §4–§6 的任务表逐条勾；验收按 §8 的清单跑。
> 一句话结论：三个需求里，**只有「手动保存」是行为变更（会改掉现有自动保存），另两个是在已有能力上补入口和补菜单项**。

---

## 0. 背景

用户在 M12 交付后提出三条（原话要点）：

1. 「表格上需要实现 添加行和列 以及删除行和列」
2. 「不能写入即保存 要用户手动保存 退出时提示是否保存」
3. 「进一步参考 Typora 优化功能，而不是页面样式。比如代码块，表格等操作逻辑上的功能上的移植」

第 1 条容易误解：**增删行列的后端命令早就写好了**（`app/src/components/tableCommands.ts`，M10 交付），缺的是可见入口。用户看不到，就等于没有。所以这一条的真实工作量在 UI，不在逻辑。

第 2 条是真正的行为变更。当前是「改动 → 800ms 防抖 → 自动写盘」，要改成「改动 → 标记未保存 → 用户按保存才写盘」，同时要有「关闭窗口时拦截并询问」。这牵动前端保存状态机、切换笔记的逻辑、以及 Rust 侧的窗口关闭事件。

第 3 条是方向性要求：不学 Typora 的样子，学它的操作。所以下文 §6 把从 Typora 1.3.8 源码里挖到的菜单项逐条对照，能搬的搬，不能搬的说明为什么。

---

## 1. 目标与不做什么

### 1.1 本轮目标

| # | 目标 | 完成判据 |
|---|------|----------|
| G1 | 表格可以「点着」增删行列 | 表头/行首/列尾出现悬浮按钮，点一下即生效，无需右键 |
| G2 | 表格可以移动行、移动列、删除整表、复制表格 | 右键菜单含这五项，且行为与 Typora 一致 |
| G3 | 保存改为手动 | 编辑后只显示「未保存」；`Ctrl+S` 或点按钮才落盘；不打字时磁盘文件不变 |
| G4 | 关闭窗口时提示保存 | 有未保存改动时关窗弹三选一（保存/不保存/取消），取消则窗口不关 |
| G5 | 代码块功能对齐 Typora | 新增「删除代码块」「复制为 HTML」；语言菜单可用键盘操作 |
| G6 | 表格编辑体验对齐 Typora | Tab 到表尾自动续行已有；补 Shift+Tab 回首、Esc 退出、方向键跨格 |

### 1.2 明确不做

- **不做界面皮肤对齐**：用户明确说「不是页面样式」。主题切换、字号、间距都不在本轮。
- **不做源码模式**（Typora 的 `Source Code Mode`）：会引入第二套编辑状态机，与本轮的表格/保存改动耦合，风险不成比例。留到 M14 评估。
- **不做拖拽调列宽**：Typora 的列宽是 DOM 层临时状态、不落盘。我们如果做，必须决定「要不要写进 Markdown」（写进去会污染文件，不写则重开就丢）。这个决策没定，先不做。
- **不引入新依赖**：见 §7，当前网络不可用，任何 `pnpm add` 都会失败。

---

## 2. 现状盘点（动手前的事实）

### 2.1 表格：逻辑齐了，入口缺了

`app/src/components/tableCommands.ts` 已导出 6 个命令，均有完整实现：

| 命令 | 签名 | 约束 |
|------|------|------|
| `tableAddRow` | `(where: "above" \| "below") => Command` | 插入点不低于分隔行 |
| `tableDeleteRow` | `Command` | 至少保留表头 + 分隔行 |
| `tableAddColumn` | `(where: "left" \| "right") => Command` | 无 |
| `tableDeleteColumn` | `Command` | 剩一列时拒绝 |
| `tableAlign` | `(align) => Command` | 需要分隔行 |
| `tableFormat` | `Command` | 需要分隔行 |

`applyTable` 里用了 `isolateHistory.of("full")`，所以每次表格操作在撤销栈里独立成一步。这一点要保住——新加的入口必须走同一批命令，不能另写一套。

当前入口只有两个：`app/src/components/FormatContextMenu.tsx` 的 `TABLE_MENU_ITEMS`（10 项）和 `app/src/components/markdownInputRules.ts` 里的快捷键（`Alt-Enter` 等）。**没有任何可见按钮。**

对照 Typora 的菜单（从 `Typora源码/Typora/resources/locales/zh-Hans.lproj/Menu.json` 提取），我们缺 5 项：

| Typora 项 | 中文 | 我们有吗 |
|-----------|------|----------|
| Move Row Up | 上移该行 | 缺 |
| Move Row Down | 下移该行 | 缺 |
| Move Column Left | 左移该列 | 缺 |
| Move Column Right | 右移该列 | 缺 |
| Copy Table | 复制表格 | 缺 |
| Delete Table | 删除表格 | 缺 |

### 2.2 保存：当前是自动保存

`app/src/App.tsx` 的现状：

- `app/src/App.tsx:557` `handleChange`：写入 `pendingSave.current`，`setSaveState("dirty")`，然后 `setTimeout(() => doSaveNow(), 800)`。
- `app/src/App.tsx:502` `doSaveNow`：`invoke("write_note", { path, content })`，成功后清 `pendingSave` 并置 `saved`。
- `app/src/App.tsx:519` `openNote`：**切换笔记前会静默保存当前笔记**（`if (pendingSave.current !== null) await doSaveNow()`）。
- 已存在 `Ctrl+S` 监听（`app/src/App.tsx:581`）与 `saveNow()`。
- 状态栏 `app/src/App.tsx:1586` 有三态文案；头部 `app/src/App.tsx:1248` 有条件显示的 `.save-indicator`。

**缺**：手动保存按钮、关窗拦截。Rust 侧 `app/src-tauri/src/lib.rs` 全文没有 `on_window_event` / `CloseRequested`，即窗口关闭完全不受控。

### 2.3 代码块：顶栏已有，能力不全

`app/src/components/markdownDecorations.ts:315` 的 `CodeFenceWidget` 已实现：

- 语言按钮（`cm-md-codelang`，点击弹出 `openLangMenu`）
- 复制按钮（`cm-md-codebtn`，走 `copyToClipboard`，2 秒后回显「已复制」）
- 折叠按钮

对照 Typora 缺：

| Typora 项 | 中文 | 说明 |
|-----------|------|------|
| Delete Code Block | 删除代码块 | 整块连围栏一起删，现在只能手动选中删 |
| Copy as HTML Code | 复制为 HTML 代码 | 复制渲染后的 `<pre><code>`，粘到邮件/网页里带样式 |

---

## 3. 方案设计

### 3.1 G1：表格悬浮按钮（这是本轮最需要设计的部分）

**问题**：按钮放哪、什么时候出现、怎么不干扰编辑。

Typora 的做法（从 `style/base-control.css` 提取的类名可见）是两套东西：

- `.ty-table-edit`：表格上方一条横向工具条，**常驻**，含增删行列和对齐按钮。
- `.typora-table-row-insert-marker` / `.typora-table-col-insert-marker`：行列之间的**悬浮插入标记**，鼠标贴近时出现，点一下在当前位置插入。

类名证据：

```
.ty-table-edit{width:100%;margin-left:-4px;position:absolute;background:0 0}
.ty-table-edit button{border:1px solid transparent;background:0 0;padding:1px 5px;font-size:12px;line-height:1.5}
.typora-table-insert-marker{position:absolute;height:20px;width:20px}
```

**我们选哪套**：选悬浮标记，不选常驻工具条。

理由：常驻工具条要占一行高度，而我们的表格是 CodeMirror 里的 `Decoration.replace` widget，插一条工具条等于给表格块增加固定高度，会让「未编辑/编辑中」两种状态的高度不一致——这正是 M10 §28.4 花了力气消除的问题（高度跳变导致点击坐标漂移）。悬浮标记绝对定位、不占布局高度，不会复发这个问题。

**具体形态**（在 `app/src/components/tableWidget.ts` 的 `toDOM` 里加，不动 `tableCommands.ts`）：

```
                  ┌─ 列插入条（表格上方，hover 显现）
                  ↓
        ┌────┬────┬────┐
   行  →│ a  │ b  │ c  │← 行尾菜单按钮
   插入 │────┼────┼────│
   条   │ d  │ e  │ f  │
        └────┴────┴────┘
                  ↑
            列插入条（表格下方）
```

- **行插入条**：贴在表格左边缘外侧，每条行间隙一个 `+`，点击 → `tableAddRow("below")` 作用于该行。
- **列插入条**：贴在表格上边缘外侧，每个列间隙一个 `+`，点击 → `tableAddColumn("right")` 作用于该列。
- **删除**：不做常驻的 `×`（误触代价太高）。改为每行行尾、每列列尾出现一个小 `▾`，点开才给「删除本行/删除本列」。或者更简单：**这一轮删除只走右键菜单**，因为右键菜单已有该项，而误删一行的挫败感远大于多点一次的麻烦。

**决策**：行/列**插入**做悬浮 `+`；**删除**保持右键菜单，并在插入条上加一个「本行/本列」的删除项作为补充。这样既满足「点着就能加」的诉求，又不给误删开口子。

**坐标与事件**：表格 widget 的 `ignoreEvent()` 返回 `true`（`app/src/components/tableWidget.ts:339`），所以按钮上的事件不会被 CodeMirror 截走，可以直接 `addEventListener`。

但点按钮前必须先提交正在编辑的格子，否则加行会基于旧内容算。现成的 `commitActiveCell(view)`（`app/src/components/tableWidget.ts:407`）可以直接用，注意它查的是 `view.dom` 而不是 `wrap`：

```ts
export function commitActiveCell(view: EditorView): void {
  view.dom.querySelector<HTMLElement>(".cm-md-cell-editing")?.blur();
}
```

这个根节点的选择是有意的：加行会重建整个 widget DOM，旧的 `wrap` 连同按钮一起作废，那份文件里 `appendRow` 的注释已经记过一次同样的坑（在旧 `wrap` 上 `querySelector` 必然落空）。所以插入条的回调里**不要缓存 `wrap`**，每次从 `view.dom` 重新查。

### 3.2 G2：补 4 个命令

在 `app/src/components/tableCommands.ts` 新增，全部复用现有的 `tableBlockAt` + `applyTable` + `splitCells` / `joinCells`：

| 新命令 | 实现要点 |
|--------|----------|
| `tableMoveRow("up" \| "down")` | 交换相邻两行的**整行文本**；表头行不动（`rowIndex <= dividerIndex` 时拒绝） |
| `tableMoveColumn("left" \| "right")` | 对每行按列索引交换；分隔行同步交换对齐标记 |
| `tableCopyTable` | 读整块文本，`copyToClipboard`；不改文档，不需要 `isolateHistory` |
| `tableDeleteTable` | 删 `block.from` 到 `block.to`，连同行尾换行；光标放到删除位置 |

`tableDeleteTable` 要小心结尾：如果表格在文档末尾，删到 `block.to` 就够；否则要多删一个换行，否则会留下一个空行。

### 3.3 G3：手动保存的状态机

**核心改动**：把 `handleChange` 里的 `setTimeout` 去掉。

```ts
// 改前
pendingSave.current = doc;
setContent(doc);
setSaveState("dirty");
setTimeout(() => doSaveNow().then(refreshNotes), 800);   // ← 删掉

// 改后
pendingSave.current = doc;
setContent(doc);
setSaveState("dirty");
if (dirtySince.current === null) dirtySince.current = Date.now();  // 记录脏起点，给状态栏用
```

**保存触发点**（全部收敛到 `saveNow()`）：

| 触发 | 行为 |
|------|------|
| `Ctrl/Cmd+S` | 已有监听，直接调 `saveNow()` |
| 点工具栏「保存」按钮 | 新增，`disabled = saveState !== "dirty"` |
| 关闭窗口 | 新增，见 §3.4 |
| 切换笔记 | **改行为**：不再静默保存，改为弹确认（见下） |

**切换笔记的新逻辑**（`openNote`）：

现在是无条件静默保存。改后：若 `pendingSave.current !== null`，弹确认「当前笔记有未保存的修改」→ 保存并切换 / 不保存直接切换 / 取消。三选一用 `window.confirm` 表达不了（只有两态），所以需要一个真正的三按钮对话框。

**对话框方案**：新增 `app/src/components/SavePrompt.tsx`，一个受控组件，返回 `Promise<"save" | "discard" | "cancel">`。不用 `window.confirm` 是因为它无法区分「取消」和「不保存」。这个组件同时供关窗和切笔记复用。

**状态栏文案**：保持三态，但 `dirty` 时加一个可点击的「保存」链接，让用户不用记快捷键。

**「已保存」的判定**：`saveState === "saved"` 表示磁盘内容 == 编辑器内容。注意 `openNote` 成功后要确保 `pendingSave.current = null`，否则刚打开的干净笔记会被误判为脏。

### 3.4 G4：关窗拦截

Tauri v2 有两条路，**必须两条都做**：

1. **前端**：`app/src/App.tsx` 用 `getCurrentWindow().onCloseRequested()`。回调里若脏则 `event.preventDefault()`，弹 `SavePrompt`，用户选「保存」则 `await saveNow()` 再 `appWindow.close()`；选「不保存」直接 `close()`；选「取消」什么都不做。
2. **后端兜底**：`app/src-tauri/src/lib.rs` 加 `.on_window_event(|window, event| { if let WindowEvent::CloseRequested { .. } = event { ... } })`。**但后端不知道自己脏不脏**——它没有前端状态。所以后端只做一件事：记录「前端已确认可关闭」的标记。更简单且更稳的做法是**只做前端拦截**，后端不碰；Tauri 的 `onCloseRequested` 已经能在窗口真的关闭前拦住。

**决策**：只做前端拦截。理由：后端拦截需要跨进程同步「脏状态」，要么加一个 `set_dirty` command（多一条状态通道，可能与前端不同步），要么让后端阻塞等前端回应（容易死锁）。前端 `onCloseRequested` 是 Tauri 官方为此设计的机制，够用。

**需要补的权限**（已实测确认）：`core:window:default` **不含** `allow-close`。

从 `app/src-tauri/gen/schemas/acl-manifests.json` 读到的 `core:window:default_permission.permissions` 共 28 项，全是只读查询（`allow-is-closable`、`allow-is-focused`、`allow-theme` …），没有 `allow-close` / `allow-destroy`。所以窗口能「被系统关掉」，但前端**不能主动调 `close()`**——而这恰恰是「保存后关闭」所必需的。

必须在 `app/src-tauri/capabilities/default.json` 的 `permissions` 里加：

```json
"core:window:allow-close"
```

不加的话表现是：用户点关闭 → 前端拦下 → 弹框 → 选「保存」→ 存完了 → 调 `close()` → **静默失败，窗口关不掉**。这类失败没有报错，只有一句 `Not allowed`，很容易被当成逻辑 bug 查半天。

**边界情况**（必须处理）：

- 无当前笔记时关窗：直接关，不弹。
- 保存失败时关窗：不能关，且要把错误显示出来，否则用户以为存上了。
- 用户连续点两次关闭：第二次点击时对话框已开着，要防止弹两个。

### 3.5 G5/G6：代码块与表格的操作细节

| 项 | 做法 |
|----|------|
| 删除代码块 | `CodeFenceWidget` 顶栏加按钮；用 `fenceFrom` / `blockTo` 已知区间整块删；删前 `isolateHistory` |
| 复制为 HTML | 把 `this.code` 包成 `<pre><code class="language-xxx">`，走 `copyToClipboard`（它已处理好 Tauri 与浏览器两条路径） |
| 语言菜单键盘操作 | `openLangMenu` 现在只能鼠标点；补 ↑↓ 选择、Enter 确认、Esc 关闭 |
| Tab 到表尾续行 | 已有（`markdownInputRules.ts`） |
| Shift+Tab 回首 | 已有（`neighbour(c, -1)`） |
| Esc 退出表格 | 已有（放弃修改并失焦） |
| 方向键跨格 | **缺**。补：在单元格内按 ←/→ 且光标已在文本首/尾时，跳到相邻格 |

---

## 4. 任务分解与顺序

顺序不是按需求编号，而是按**依赖与风险**排：先做不会破坏现有行为的部分（表格），最后做改行为的（保存）。这样万一中途要停，停在一个内部自洽的状态。

| 阶段 | 任务 | 文件 | 风险 |
|------|------|------|------|
| P0 | 建立验台基线：跑通现有 12 个表格测试，确认构建通过 | — | 无 |
| P1 | 补 4 个表格命令 + 单测 | `app/src/components/tableCommands.ts`、`app/scripts/table-widget.test.mts` | 低 |
| P2 | 右键菜单接新命令 | `app/src/components/FormatContextMenu.tsx` | 低 |
| P3 | 表格悬浮插入条 | `app/src/components/tableWidget.ts`、`app/src/App.css` | **中**（要靠坐标定位） |
| P4 | 代码块两个新按钮 + 语言菜单键盘 | `app/src/components/markdownDecorations.ts` | 低 |
| P5 | 方向键跨格 | `app/src/components/tableWidget.ts` | 低 |
| P6 | 手动保存：去掉防抖、加保存按钮 | `app/src/App.tsx` | **中**（易漏掉某个触发点） |
| P7 | `SavePrompt` 三按钮对话框 | 新文件 `app/src/components/SavePrompt.tsx`、`app/src/App.css` | 低 |
| P8 | 关窗拦截 | `app/src/App.tsx`、capabilities | **中**（权限 + 死锁） |
| P9 | 端到端验收 | — | — |

---

## 5. 关键技术决策

| 决策 | 结论 | 为什么 |
|------|------|--------|
| 表格增删入口 | 悬浮 `+` 插入条 + 右键菜单删除 | 常驻工具条会增加块高度，破坏 M10 已修好的「高度恒定」 |
| 关闭拦截放前端还是后端 | 前端 | 后端无脏状态，跨进程同步易失步/死锁 |
| 三选一对话框 | 自研 `SavePrompt` 组件 | `window.confirm` 只有两态，无法表达「取消」 |
| 保存按钮位置 | 头部工具区 + 状态栏 | 头部是主入口，状态栏在视线焦点附近，两处都不碍事 |
| 新依赖 | 一个都不加 | 见 §7 |

---

## 6. Typora 功能对照总表

从 `Typora源码/Typora/resources/locales/zh-Hans.lproj/Menu.json` 与 `Front.json` 提取，逐条判断。这张表是「第 3 条需求」的完整应答。

### 6.1 表格

| Typora 功能 | 中文 | 本轮 | 说明 |
|-------------|------|------|------|
| Insert Table | 插入表格 | ✅ 已有 | `Ctrl+T` |
| Add Row Above | 上方插入行 | ✅ 已有 | 右键 + `Alt-Shift-Enter` |
| Add Row Below | 下方插入行 | ✅ 已有 | 右键 + `Alt-Enter` |
| Delete Row | 删除行 | ✅ 已有 | 右键；**P3 补行尾按钮** |
| Add Column Before | 左侧插入列 | ✅ 已有 | 右键 + `Alt-Left` |
| Add Column After | 右侧插入列 | ✅ 已有 | 右键 + `Alt-Right` |
| Delete Column | 删除列 | ✅ 已有 | 右键；**P3 补列尾按钮** |
| Align Left/Center/Right | 左/中/右对齐 | ✅ 已有 | 右键 |
| Move Row Up/Down | 上移/下移该行 | 🆕 P1 | |
| Move Column Left/Right | 左移/右移该列 | 🆕 P1 | |
| Copy Table | 复制表格 | 🆕 P1 | |
| Delete Table | 删除表格 | 🆕 P1 | |
| Prettify Source Code | 格式化表格源码 | 🆕 P2 | 即现有 `tableFormat`，补菜单项 |
| Resize Table | 调整表格 | ❌ 不做 | 列宽是否落盘未决策，见 §1.2 |
| （无对应） | 行/列悬浮插入 | 🆕 P3 | 我们比 Typora 更靠前的一点 |

### 6.2 代码块

| Typora 功能 | 中文 | 本轮 |
|-------------|------|------|
| Code Fences | 代码块 | ✅ 已有（`Ctrl+Shift+K`） |
| Delete Code Block | 删除代码块 | 🆕 P4 |
| Copy as HTML Code | 复制为 HTML 代码 | 🆕 P4 |
| 语言切换 | — | ✅ 已有按钮，P4 补键盘 |
| 复制代码 / 折叠 | — | ✅ 已有 |

### 6.3 全局

| Typora 功能 | 本轮 | 理由 |
|-------------|------|------|
| Source Code Mode | ❌ | 第二套状态机，风险不成比例 |
| Table of Contents | 已有大纲面板 | 等价 |
| Insert Paragraph Before/After | ❌ | 收益低，`Ctrl+Enter` 类需求不迫切 |

---

## 7. 环境与工具（已实测）

### 7.1 能用的

| 用途 | 方式 | 状态 |
|------|------|------|
| TypeScript 类型检查 | `pnpm build`（= `tsc && vite build`） | ✅ |
| 单元测试 | `node --experimental-strip-types app/scripts/table-widget.test.mts` | ✅ 现有 12 passed |
| 完整打包 | `bash .shims/run-full-build.sh` | ✅ 约 2m33s |
| 无头浏览器验收 | `tools/probe.mjs`、`tools/shot-scene.mjs`（Edge headless） | ✅ |
| 测试页面服务 | `tools/serve.mjs`（端口 8731） | ✅ |

Node 路径：`C:/Users/www/.dsh/dsh-runtimes/dsh-next-primary-runtime/dependencies/node/bin/node.exe`（不在 PATH 里）。

### 7.2 装不了的（重要）

**当前网络不可用，无法安装任何新依赖。** 实测：

```
proxy 3067: ECONNREFUSED
registry.npmjs.org: 无法连接
registry.npmmirror.com: EGONNREFUSED
pnpm add -D vitest → ERR_PNPM_NO_OFFLINE_META（本地 store 里也没有）
```

**影响**：装不了 `vitest`、`jsdom`、`@testing-library`、`playwright`。所以：

- 单元测试继续用 Node 自带的 `--experimental-strip-types` 直接跑 `.mts`，**不要写参数属性**（strip-only 模式不支持，这是 M10 踩过的坑）。
- DOM 相关的验证靠 headless Edge（`tools/probe.mjs` 在 iframe 里跑脚本并把结果写进 `<pre>` 再读回）。
- 交互验证靠手动 + 截图。

**如果之后网络恢复**，建议补装（记录在此，不在本轮执行）：

```bash
pnpm add -D vitest jsdom @vitest/coverage-v8
```

vitest 的价值在于能给 `tableCommands.ts` 这种纯函数模块写真正的单测，而现在只能测不依赖 DOM 的部分。

### 7.3 需要的 skill

已加载并应用的：`better-notes`（本文件的编号与命名规范）。

本轮**不需要**其他 skill：`office` 系列用于 Office 文档，`diagnose-windows-sandbox-acl` 用于沙箱权限问题（M12 已解决，本轮不涉及）。

---

## 8. 验收清单

每项都要有可复现的操作路径，不能只看代码。

### 8.1 表格

- [ ] 光标进表格，左侧出现行插入 `+`，鼠标移开消失
- [ ] 点某行下方的 `+`，该行下方插入空行，光标进新行
- [ ] 表格上方出现列插入 `+`，点右列 `+`，该列右侧插入空列
- [ ] 右键「上移该行」，该行与上一行互换；表头行不参与
- [ ] 右键「左移该列」，该列与左列互换
- [ ] 右键「复制表格」，粘贴到别处得到同样的表格
- [ ] 右键「删除表格」，整块消失，不留空行
- [ ] 每次操作后按 `Ctrl+Z`，**只撤销这一步**（验证 `isolateHistory` 没被破坏）
- [ ] 中英混排的表格，插入列后各列不错位

### 8.2 保存

- [ ] 打开笔记，不动它，状态栏显示「已保存」
- [ ] 输入一个字，状态栏变「有未保存修改」，**等 30 秒**，磁盘文件仍是旧内容
- [ ] 按 `Ctrl+S`，状态栏回「已保存」，磁盘文件更新
- [ ] 点头部「保存」按钮，同上
- [ ] 有未保存修改时切换到另一篇笔记，弹出三选一
  - [ ] 选「保存」→ 旧笔记已写盘，新笔记打开
  - [ ] 选「不保存」→ 旧笔记未变，新笔记打开
  - [ ] 选「取消」→ 留在原笔记，内容不丢

### 8.3 关窗

- [ ] 无修改时点关闭，窗口直接关
- [ ] 有修改时点关闭，弹三选一
  - [ ] 「保存」→ 写盘后关闭
  - [ ] 「不保存」→ 直接关闭，磁盘未变
  - [ ] 「取消」→ 窗口不关，内容仍在
- [ ] 保存失败场景（把库目录设只读后试）→ 不关闭，错误可见

### 8.4 代码块

- [ ] 代码块顶栏出现「删除」按钮，点击整块消失
- [ ] 「复制为 HTML」后粘到网页，是带样式的代码块
- [ ] 语言菜单可以用 ↑↓ 选、Enter 确认、Esc 取消

### 8.5 回归

- [ ] `pnpm build` 通过
- [ ] `node --experimental-strip-types app/scripts/table-widget.test.mts` 全绿
- [ ] 现有 12 个用例一个不少
- [ ] 表格内按 Enter 仍是「跳到下一行同列」（M10 的行为不能退化）
- [ ] 末格按 Tab 仍会自动续行

---

## 9. 风险

| 风险 | 影响 | 应对 |
|------|------|------|
| 悬浮条定位随滚动漂移 | 按钮点不中 | 用 `getBoundingClientRect()` 相对 wrap 定位，滚动时重建；先在验台验证再进主应用 |
| 删除表格后留下空行 | 观感差 | `tableDeleteTable` 单独处理文档尾部边界，加测试用例 |
| 关窗拦截导致窗口关不掉 | 用户被困 | 「取消」路径必须真的不拦截；连续触发要防重入 |
| 手动保存改坏了某条隐式保存路径 | 数据丢失 | §8.2 逐条验；`openNote` 的三选一必须覆盖 |
| 无网络导致无法补测试框架 | 只能靠手验 | 用 `tools/probe.mjs` 做可重复的 DOM 断言，把关键交互写成脚本 |

---

## 10. 交付物

| 类型 | 路径 |
|------|------|
| 本计划 | `docs/M13-开发计划-表格与保存与Typora移植.md` |
| 代码变更 | 上述 P1–P8 涉及的文件 |
| 测试 | `app/scripts/table-widget.test.mts`（扩充） |
| 完成后补写 | `docs/开发计划.md` 新增 §31（M13 完成状态） |
