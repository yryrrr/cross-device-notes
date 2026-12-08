/**
 * 主题清单
 *
 * 取色来自 Typora 内置主题（github / night / newsprint / pixyll / whitey）
 * 与 nocturne 主题（suhan42/typora-nocturne-theme）。
 * 真正的颜色定义在 `themes.css` 里，这里只登记 id、显示名和明暗归属 ——
 * 新增主题时两处都要加：CSS 里加一段 `[data-theme="<id>"]`，这里加一行。
 */
export interface ThemeMeta {
  id: string;
  label: string;
  /** 明暗归属：仅用于界面上的分组与「跟随系统」判定 */
  kind: "light" | "dark";
  /** 一句话描述，用来在选择器里区分同名气质 */
  hint: string;
  /**
   * 选择器里的三块预览色：[背景, 正文, 强调色]。
   *
   * 这里抄一份而不是运行时读 CSS 变量：面板里要同时画七套主题的色块，
   * 而 CSS 变量只反映当前生效的那一套（要读别的得临时切 data-theme 再读，
   * 会引起整页重排闪烁）。改 themes.css 的取色时记得同步这三项。
   */
  swatch: [string, string, string];
}

export const THEMES: ThemeMeta[] = [
  {
    id: "github",
    label: "GitHub",
    kind: "light",
    hint: "清爽中性，默认",
    swatch: ["#ffffff", "#1f2328", "#0969da"],
  },
  {
    id: "nocturne-bright",
    label: "夜曲·亮",
    kind: "light",
    hint: "淡紫柔和",
    swatch: ["#fbf8ff", "#2d2834", "#7542bd"],
  },
  {
    id: "newsprint",
    label: "Newsprint",
    kind: "light",
    hint: "暖米色衬线",
    swatch: ["#f3f2ee", "#1f0909", "#065588"],
  },
  {
    id: "pixyll",
    label: "Pixyll",
    kind: "light",
    hint: "留白宽松衬线",
    swatch: ["#ffffff", "#333333", "#463f5c"],
  },
  {
    id: "whitey",
    label: "Whitey",
    kind: "light",
    hint: "极简两端对齐",
    swatch: ["#fefefe", "#333333", "#2484c1"],
  },
  {
    id: "night",
    label: "Night",
    kind: "dark",
    hint: "暗灰，接近原生",
    swatch: ["#363b40", "#b8bfc6", "#4a89dc"],
  },
  {
    id: "nocturne",
    label: "夜曲",
    kind: "dark",
    hint: "暗紫，长时间写作",
    swatch: ["#211d25", "#e8e6ec", "#b080ff"],
  },
];

export const DEFAULT_THEME = "github";

const STORAGE_KEY = "note-app.theme";

/** 读取上次选择的主题；存储不可用（隐私模式等）时静默回退默认值 */
export function loadTheme(): string {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved && THEMES.some((t) => t.id === saved)) return saved;
  } catch {
    /* 忽略：读不到就用默认主题 */
  }
  return DEFAULT_THEME;
}

export function saveTheme(id: string): void {
  try {
    localStorage.setItem(STORAGE_KEY, id);
  } catch {
    /* 忽略：存不下不影响本次使用 */
  }
}

export function themeById(id: string): ThemeMeta {
  return THEMES.find((t) => t.id === id) ?? THEMES[0];
}
