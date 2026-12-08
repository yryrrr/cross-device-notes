/**
 * 代码块顶栏的语言选择菜单。
 *
 * 为什么要单独一个文件：这是「按需弹出的浮层」，
 * 需要 fixed 定位（`.cm-line` / 编辑器滚动容器都是裁剪上下文，
 * absolute 会被裁掉）、点外部关闭、键盘上下选择——
 * 这些逻辑塞进 widget 里会让 widget 无法 `eq()` 复用。
 *
 * 定位沿用 ThemeMenu 的做法：拿锚点 `getBoundingClientRect()` 后 fixed 贴边，
 * 并保证不越出视口（下方放不下就向上翻）。
 */

/** 常用语言：前面几个是最高频的，`text` 放在最后表示「当纯文本」 */
export const CODE_LANGS: { id: string; label: string }[] = [
  { id: "js", label: "JavaScript" },
  { id: "ts", label: "TypeScript" },
  { id: "python", label: "Python" },
  { id: "bash", label: "Shell / Bash" },
  { id: "json", label: "JSON" },
  { id: "sql", label: "SQL" },
  { id: "html", label: "HTML" },
  { id: "css", label: "CSS" },
  { id: "rust", label: "Rust" },
  { id: "go", label: "Go" },
  { id: "java", label: "Java" },
  { id: "kotlin", label: "Kotlin" },
  { id: "c", label: "C" },
  { id: "cpp", label: "C++" },
  { id: "csharp", label: "C#" },
  { id: "php", label: "PHP" },
  { id: "ruby", label: "Ruby" },
  { id: "lua", label: "Lua" },
  { id: "yaml", label: "YAML" },
  { id: "toml", label: "TOML" },
  { id: "ini", label: "INI" },
  { id: "powershell", label: "PowerShell" },
  { id: "dockerfile", label: "Dockerfile" },
  { id: "diff", label: "Diff" },
  { id: "mermaid", label: "Mermaid 图表" },
  { id: "markdown", label: "Markdown" },
  { id: "text", label: "纯文本" },
];

/**
 * 在 `anchor` 附近弹出语言列表。
 * @param current 当前语言（用于打勾）；传 `""` 表示还没指定
 * @param onPick  选中后回调，`text` 表示不带语言
 */
export function openLangMenu(
  anchor: HTMLElement,
  current: string,
  onPick: (lang: string) => void,
): void {
  const norm = (current || "").toLowerCase();
  // 老笔记里可能有 `sh`/`shell`/`zsh` 这类写法，归一到列表里的 id 才好打勾
  const alias: Record<string, string> = {
    sh: "bash",
    shell: "bash",
    zsh: "bash",
    console: "bash",
    jsx: "js",
    tsx: "ts",
    javascript: "js",
    typescript: "ts",
    py: "python",
    yml: "yaml",
    ps: "powershell",
    ps1: "powershell",
    "c++": "cpp",
    cs: "csharp",
    "c#": "csharp",
    plain: "text",
    plaintext: "text",
  };
  const activeId = alias[norm] ?? norm;

  const menu = document.createElement("div");
  menu.className = "lang-menu";
  menu.setAttribute("role", "menu");

  const items: HTMLButtonElement[] = [];
  for (const lang of CODE_LANGS) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "lang-menu-item";
    btn.setAttribute("role", "menuitem");
    if (lang.id === activeId) btn.classList.add("is-active");
    btn.textContent = lang.label;
    if (lang.id === activeId) {
      const tick = document.createElement("span");
      tick.className = "lang-menu-tick";
      tick.textContent = "✓";
      btn.appendChild(tick);
    }
    btn.addEventListener("mousedown", (e) => {
      // 拦掉 mousedown：否则点菜单会先把光标塞进代码块，顶栏连同锚点一起被替换
      e.preventDefault();
      e.stopPropagation();
    });
    btn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      close();
      onPick(lang.id);
    });
    items.push(btn);
    menu.appendChild(btn);
  }

  function close() {
    menu.remove();
    window.removeEventListener("mousedown", onOutside, true);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("resize", close);
    window.removeEventListener("scroll", close, true);
  }

  function onOutside(e: MouseEvent) {
    if (!menu.contains(e.target as Node)) close();
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close();
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const idx = items.findIndex((b) => b === document.activeElement);
    const next =
      e.key === "ArrowDown"
        ? (idx + 1 + items.length) % items.length
        : (idx - 1 + items.length) % items.length;
    items[next].focus();
  }

  document.body.appendChild(menu);

  // 先量再摆：菜单高度要等渲染后才知道，这样下方放不下时能干净地向上翻
  const rect = anchor.getBoundingClientRect();
  const mh = menu.offsetHeight;
  const mw = menu.offsetWidth;
  const below = rect.bottom + 4;
  const top = below + mh > window.innerHeight - 8 ? Math.max(8, rect.top - mh - 4) : below;
  const left = Math.min(Math.max(8, rect.left), Math.max(8, window.innerWidth - mw - 8));
  menu.style.top = `${Math.round(top)}px`;
  menu.style.left = `${Math.round(left)}px`;

  items[Math.max(0, items.findIndex((b) => b.classList.contains("is-active")))].focus();

  // 捕获阶段监听外部点击：顶栏的 mousedown 会 preventDefault，冒泡阶段可能收不到
  setTimeout(() => {
    window.addEventListener("mousedown", onOutside, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", close);
    // 编辑区滚动时菜单会飘走，直接关掉最省事
    window.addEventListener("scroll", close, true);
  }, 0);
}
