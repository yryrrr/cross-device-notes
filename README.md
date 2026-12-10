# 跨设备笔记软件

> 纯文本 Markdown 笔记 + 本地优先 + 多端同步。桌面端基于 Tauri 2，移动端复用同一套前端。

一个自用的跨设备笔记工具：笔记以 `.md` 纯文本存在你自己的文件夹里，随时能用任何编辑器打开；应用只负责把「编辑体验」和「多端同步」做好。

---

## 特性

**编辑器**
- 所见即所得的 Markdown 混合排版：光标所在行显示源码，其余行直接渲染
- 表格、任务列表、代码块（带顶栏：语言选择 / 复制 / 折叠）、Mermaid 图、KaTeX 公式
- 大纲面板：按标题层级建树，可折叠，点击跳转
- 输入 ```` ``` ```` 自动补全围栏，不会把下文吞进代码块
- 格式工具栏 + 右键菜单，快捷键对齐常见编辑器

**数据**
- 笔记就是磁盘上的 `.md`，库目录随意选择，标准 Markdown 无锁定
- 正文用 CRDT（Automerge）合并，多端并发编辑不冲突
- 版本历史：**手动快照** + 里程碑标记 + 恢复（不做后台自动快照，避免历史被噪音填满）
- 附件本地化：外链图片一键下载进 `attachments/`
- 回收站：软删除可在库里找回
- 支持 E2EE（可选，Argon2 + ChaCha20-Poly1305）

**同步与共享**
- WebDAV 同步（坚果云 / Nextcloud / 自建）
- 局域网直连同步（同一 Wi-Fi 下两台设备直接对传，无需公网）
- 局域网共享：内置 HTTP 服务，手机浏览器直接访问当前库
- 全库导出（含 ZIP）

**其他**
- 7 套主题、字号缩放、深浅色
- 全局快捷键快速捕捉（`quick capture`）
- 搜索：文件名 + 正文 + 标签 + 反链

---

## 快速开始

### 直接使用（Windows）

从 [Releases](../../releases) 下载 `笔记软件.exe`，放到任意文件夹双击运行。首次启动选择一个笔记库目录即可。

> 便携版：把 exe 和它旁边的 `note-app-data/`、`webview2-data/` 一起带走，换台电脑继续用。

### 从源码构建

需要 Node.js 20+、pnpm、Rust 1.77+。

```bash
cd app
pnpm install
pnpm build          # 前端产物 -> app/dist
pnpm tauri build    # 桌面端安装包 -> app/src-tauri/target/release/bundle/
```

只想跑开发模式：

```bash
cd app
pnpm dev            # 前端热更新
pnpm tauri dev      # 桌面窗口 + 热更新
```

移动端（Android）见 [docs/BUILD.md](docs/BUILD.md) 第 4 节。

---

## 项目结构

```
app/                       # Tauri 2 应用（前端 + Rust 后端）
├── src/                   # React + CodeMirror 6 前端
│   ├── components/        # 编辑器、大纲、侧栏、面板
│   ├── lib/               # 与 Rust 的桥接层
│   └── themes.ts          # 主题定义
├── src-tauri/
│   ├── src/               # Rust：vault / store / sync / lan / history ...
│   └── gen/android/       # Android 工程脚手架
├── dist/                  # 前端构建产物（不入库）
└── node_modules/          # （不入库）
docs/                      # 开发计划、优化计划、构建说明
tools/                     # 构建辅助脚本
便携版/                     # 便携版运行时目录（二进制不入库）
需求.md                     # 需求说明
```

---

## 文档

| 文档 | 内容 |
| --- | --- |
| [**docs/功能介绍.md**](docs/功能介绍.md) | **详细功能介绍**：按「用户能做什么」组织，15 章覆盖编辑器、表格、数据、搜索、历史、同步、局域网等 |
| [需求.md](需求.md) | 原始需求与硬性约束 |
| [docs/开发计划.md](docs/开发计划.md) | 架构、数据模型、同步协议、里程碑与各阶段完成状态 |
| [docs/M13-开发计划-表格与保存与Typora移植.md](docs/M13-开发计划-表格与保存与Typora移植.md) | 表格交互、手动保存、Typora 移植的施工计划 |
| [docs/发布说明-0.1.0.md](docs/发布说明-0.1.0.md) | 0.1.0 版本变更与产物说明 |
| [docs/发布说明-0.1.1.md](docs/发布说明-0.1.1.md) | 0.1.1 版本变更（表格滚动条修复与样式对齐） |
| [docs/BUILD.md](docs/BUILD.md) | 构建环境与常见问题 |
| [docs/FAQ.md](docs/FAQ.md) | 常见问题（含「笔记库只能读」） |

---

## 已知限制

- 移动端为**实验性**：APK 可构建，但手势与大屏适配仍在完善
- 同步冲突采用「正文 CRDT 合并 + 元数据字段级策略」，暂不支持同一文件的二进制附件并发修改
- 仅支持 Windows 桌面打包（macOS / Linux 理论上可构建，未验证）

---

## 许可

个人项目，未指定开源许可。如需引用请先联系作者。
