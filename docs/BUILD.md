# 构建说明

本文只讲**怎么把源码变成可运行的产物**，架构设计见 [开发计划.md](开发计划.md)。

---

## 1. 环境要求

| 依赖 | 版本 | 说明 |
| --- | --- | --- |
| Node.js | 20 LTS 或更高 | `pnpm build` 跑 Vite |
| pnpm | 9+ | 仓库用 `pnpm-lock.yaml` |
| Rust | 1.77+ | Tauri 2 要求；`edition = "2024"` 需要较新的工具链 |
| WebView2 Runtime | 常青版 | Win10/11 通常已内置 |
| Visual Studio Build Tools | 2022，含「C++ 桌面开发」 | 链接 Rust 目标文件用 |

检查是否就绪：

```bash
node -v && pnpm -v && cargo --version && rustc --version
```

---

## 2. 桌面端构建

```bash
cd app
pnpm install
pnpm build          # tsc 类型检查 + vite 打包 -> app/dist
pnpm tauri build    # 调 rustc 编后端，产出 exe 与安装包
```

产物位置：

```
app/dist/                                              # 前端静态资源
app/src-tauri/target/release/app.exe                   # 免安装可执行文件
app/src-tauri/target/release/bundle/msi/*.msi          # MSI 安装包
app/src-tauri/target/release/bundle/nsis/*-setup.exe   # NSIS 安装包
```

> **注意**：`pnpm build` 会**清空 `app/dist`**。如果你之前用 `tools/` 里的预览脚本生成过页面，
> 每次 build 后都要重新生成，否则预览页会 404。

### 只想改前端

```bash
cd app
pnpm dev          # 浏览器里打开 http://localhost:1420
```

此时没有 Tauri 后端，所有 `invoke` 调用都会失败。要连后端：

```bash
pnpm tauri dev    # 桌面窗口 + 前端热更新
```

---

## 3. 便携版打包

便携版的本质是「exe + 两个数据目录放在一起」：

```
便携版/
├── 笔记软件.exe            # 由 target/release/app.exe 改名而来
├── webview2-data/          # WebView2 用户数据（首次运行自动生成）
└── note-app-data/          # 侧车：索引、版本历史、同步状态
```

复制整个 `便携版/` 文件夹到新机器即可继续使用。**注意**：`note-app-data/` 里存的是索引，
`.md` 本体在你自己选的笔记库目录里，别只拷 `便携版/`。

---

## 4. Android 构建（实验性）

Android 构建比桌面端麻烦得多，仓库里为它准备了 `tools/` 下的下载脚本和 `app/src-tauri/gen/android/` 脚手架。

```bash
# 1. 下载 JDK 与 Android cmdline-tools
node tools/download-mobile-tools.mjs

# 2. 初始化 Android 工程（首次）
cd app
pnpm tauri android init

# 3. 构建
pnpm tauri android build --apk
```

产物在 `app/src-tauri/gen/android/app/build/outputs/apk/`。

> 需要 `ANDROID_HOME` / `JAVA_HOME` 指向正确位置，且路径里**不要有中文和空格**
> （Gradle 对非 ASCII 路径的支持很差）。仓库的 `.shims/` 下有辅助脚本可参考。

---

## 5. 常见构建问题

### `'node' is not recognized`（pnpm 自己找不到 node）

即使 `node` 在 PATH 里，pnpm 内部 spawn 时也可能找不到。把 node 的 bin 目录**同时**加入 PATH，
并直接调用：

```bash
export PATH="/path/to/node/bin:$PATH"
node /path/to/pnpm/bin/pnpm.mjs build
```

### `cargo` 拉依赖报 schannel / TLS 错误

企业网络或代理环境下 cargo 的 Windows 证书链可能失败。仓库提供 `tools/cargo-registry-proxy.mjs`：
它用 Node 的 OpenSSL 拉 crates.io，再以纯 HTTP 供给 cargo。配合 `.cargo/config.toml` 里的
`replace-with = "local-proxy"` 使用：

```bash
node tools/cargo-registry-proxy.mjs &   # 监听 127.0.0.1:8787
```

### tauri 打包时下载 NSIS/WiX 卡住

Tauri 打包需要下载 bundler 工具。设置镜像加速：

```bash
export TAURI_BUNDLER_TOOLS_GITHUB_MIRROR="https://ghfast.top"
```

### `error: linker 'link.exe' not found`

没装 Visual Studio 的 C++ 工具链。装 **Visual Studio Build Tools 2022**，
勾选「使用 C++ 的桌面开发」，然后重开终端。
