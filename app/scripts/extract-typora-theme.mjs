/**
 * 从 Typora 源码的 CSS 里抽取「正文排版」参数，生成 themes.css 用的变量片段。
 *
 * 为什么要有这个脚本：手抄一遍 Typora 的标题字号/行距/边距，抄错了看不出来，
 * 而且以后想调只敢改不敢信。这里直接把 Typora 自己的 CSS 当数据源解析，
 * 生成的数字就是原版数字 —— 也就是「一比一」这件事可以被验证，而不是靠肉眼。
 *
 * 用法：
 *   node scripts/extract-typora-theme.mjs                    # 打印 JSON
 *   node scripts/extract-typora-theme.mjs --css              # 打印 CSS 片段
 *   node scripts/extract-typora-theme.mjs --css --out src/typora-metrics.css
 *
 * Typora 源码不在仓库里（234MB），路径通过 --src 指定，默认取同级目录。
 */
import fs from "node:fs";
import path from "node:path";

const args = process.argv.slice(2);
const srcArg = args.indexOf("--src");
const SRC =
  srcArg >= 0
    ? args[srcArg + 1]
    : path.resolve(
        import.meta.dirname,
        "../../Typora源码/Typora/resources/style/themes",
      );
const AS_CSS = args.includes("--css");

/** Typora 里我们 1:1 复刻的五个内置主题 */
const THEMES = ["github", "night", "newsprint", "pixyll", "whitey"];

/**
 * 把 CSS 解析成有序规则表。
 *
 * 为什么要真解析而不是正则抠单条：CSS 是**后写的赢**。
 * 只取「第一条命中的 `h6` 规则」会拿到 `h1,h2,...,h6 { }` 那条合并规则
 * （它没有 font-size），而真正的 `h6 { font-size: 1em }` 在后面被漏掉
 * —— 结果就是生成的变量表里 h6 没有字号，看起来像「Typora 没定义」。
 *
 * 做的处理：
 * - 去掉注释；
 * - CRLF 归一成 LF（Typora 的 css 是 CRLF，不归一化 `h1,\nh2` 永远匹配不上）；
 * - 展开一层 `@media`，把里面的规则当作带条件的普通规则；
 * - 按 `}` 逐条切，记录选择器组与声明体。
 */
function parseRules(css) {
  const clean = css.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\r\n?/g, "\n");
  const rules = [];
  let i = 0;

  while (i < clean.length) {
    // 跳过空白
    while (i < clean.length && /\s/.test(clean[i])) i += 1;
    if (i >= clean.length) break;

    // 选择器（或 @media 块）读到 `{`
    const braceAt = clean.indexOf("{", i);
    if (braceAt < 0) break;
    const selectorText = clean.slice(i, braceAt).trim();

    if (selectorText.startsWith("@media")) {
      // 找配对的 `}`，把中间内容递归解析
      let depth = 1;
      let j = braceAt + 1;
      while (j < clean.length && depth > 0) {
        if (clean[j] === "{") depth += 1;
        else if (clean[j] === "}") depth -= 1;
        j += 1;
      }
      const inner = clean.slice(braceAt + 1, j - 1);
      const condition = selectorText.slice("@media".length).trim();
      for (const r of parseRules(inner)) {
        rules.push({ ...r, media: condition });
      }
      i = j;
      continue;
    }

    if (selectorText.startsWith("@")) {
      // @font-face / @import 等：整块跳过
      let depth = 1;
      let j = braceAt + 1;
      while (j < clean.length && depth > 0) {
        if (clean[j] === "{") depth += 1;
        else if (clean[j] === "}") depth -= 1;
        j += 1;
      }
      i = j;
      continue;
    }

    // 普通规则
    const closeAt = clean.indexOf("}", braceAt);
    if (closeAt < 0) break;
    const body = clean.slice(braceAt + 1, closeAt);
    rules.push({
      selectors: selectorText
        .split(",")
        .map((s) => s.trim().replace(/\s+/g, " "))
        .filter(Boolean),
      body,
      media: null,
    });
    i = closeAt + 1;
  }

  return rules;
}

/** 从声明体里取一个属性值；取不到返回空串 */
function prop(body, name) {
  const re = new RegExp(
    String.raw`(?:^|;)\s*` +
      name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") +
      String.raw`\s*:\s*([^;]+)`,
  );
  const m = body.match(re);
  return m ? m[1].trim() : "";
}

/**
 * 按 CSS 层叠取某组选择器下、某属性最终生效的值。
 *
 * @param rules     解析出来的规则表（文档顺序）
 * @param selectors 目标选择器集合（例如 ['h1']）
 * @param name      属性名
 * @param opts.wide 是否采用「宽屏媒体查询」里的值（>=1400px 那档）
 */
function cascade(rules, selectors, name, opts = {}) {
  let value = "";
  for (const r of rules) {
    // 媒体查询里的规则只在明确要求宽屏时采用；不带媒体的一律采用
    if (r.media) {
      if (!opts.wide) continue;
      if (!/>=\s*1400px|min-width:\s*1400px/.test(r.media)) continue;
    }
    if (!r.selectors.some((s) => selectors.includes(s))) continue;
    const v = prop(r.body, name);
    if (v) value = v; // 后写的赢
  }
  return value;
}

/** em/rem 换算成 px；unitless（行高）原样保留 */
function toPx(value, rootPx) {
  if (!value || /^(inherit|initial|unset|auto)$/.test(value.trim())) return "";
  const v = value.trim();
  const m = /^([\d.]+)(em|rem|px)$/.exec(v);
  if (!m) return v;
  const n = parseFloat(m[1]);
  return m[2] === "px" ? `${round(n)}px` : `${round(n * rootPx)}px`;
}

/**
 * 行高归一成「无单位倍数」。
 *
 * Typora 各主题写法不统一：github `line-height:1.6`、night `1.625rem`、
 * newsprint `1.5em`、pixyll `1.5rem`。无单位才是可继承的相对值，带单位
 * 的行高会写死像素，正文字号一变就崩。这里统一换成倍数：
 * 1.625rem / 16px = 1.625。
 */
function toLineHeight(value, rootPx, fontSize = "") {
  if (!value || /^(inherit|initial|unset|normal)$/.test(value.trim())) return "";
  const v = value.trim();
  // 无单位 = 已经是倍数，直接用（Typora 多数主题写 1.6 / 1.4 这种）
  if (/^[\d.]+$/.test(v)) return v;
  // 带单位：先换算成 px，再除以「该元素自己的字号」才是倍数。
  // 注意 base 必须用元素字号而不是 root：pixyll 的 body 是 21px，
  // 若拿 root(14px) 当分母，1.5rem=21px 会算成 1.5 倍，看着对但其实是错的；
  // 换成 21px 作分母才是 1 倍。这里 fontSize 传的就是元素字号。
  const m = /^([\d.]+)(em|rem|px)$/.exec(v);
  if (!m) return "";
  const n = parseFloat(m[1]);
  const px = m[2] === "px" ? n : n * rootPx;
  const base = parseFloat(fontSize) || rootPx;
  return String(round(px / base));
}

function round(n) {
  return Math.round(n * 100) / 100;
}

/**
 * Typora 的默认样式在 base.css 里，主题 css 只覆盖一部分。
 *
 * 这就是为什么 whitey 的 h2/h3 在自己文件里没有 font-size —— 它继承自
 * base.css 的 `h2{font-size:1.8rem}`。若只解析主题 css，这些字段会空着，
 * 看起来像「Typora 没定义字号」，实际上是被上一层兜住了。
 * 所以把 base.css 当作层叠的第一张表，主题表叠在它上面。
 */
const BASE_CSS = path.join(SRC, "..", "base.css");
const baseRules = fs.existsSync(BASE_CSS)
  ? parseRules(fs.readFileSync(BASE_CSS, "utf8"))
  : [];

/**
 * 取 margin-top / margin-bottom，能识别 shorthand。
 *
 * Typora 里有些主题只写 `margin: 0` 或干脆不写，真实值来自 base.css 的
 * `margin-top:1rem` 或者 shorthand 的展开。直接读 `margin-top` 会漏掉
 * `margin: 1rem 0` 这种情况（github 的 h1..h6 就是合并规则里写的）。
 */
function marginOf(rules, selector, side, opts = {}) {
  const direct = cascade(rules, [selector], `margin-${side}`, opts);
  // shorthand 后写会覆盖 longhand，所以取最后一个出现的 margin / margin-top
  let lastKind = "";
  let lastVal = "";
  for (const r of rules) {
    if (r.media) {
      if (!opts.wide) continue;
      if (!/>=\s*1400px/.test(r.media)) continue;
    }
    if (!r.selectors.includes(selector)) continue;
    const longhand = prop(r.body, `margin-${side}`);
    const short = prop(r.body, "margin");
    // 同一条规则里 longhand 优先（CSS 里 longhand 排在 shorthand 后时生效）
    if (longhand) {
      lastKind = "longhand";
      lastVal = longhand;
    }
    if (short) {
      const parts = short.split(/\s+/);
      const v =
        side === "top"
          ? parts[0]
          : parts.length >= 3
            ? parts[2]
            : parts[0];
      if (!longhand) {
        lastKind = "shorthand";
        lastVal = v;
      }
    }
  }
  return lastKind ? lastVal : direct;
}

const out = {};

for (const theme of THEMES) {
  const file = path.join(SRC, `${theme}.css`);
  const raw = fs.readFileSync(file, "utf8");
  // base 在前、主题在后 —— 后者覆盖前者，正是浏览器的真实顺序
  const rules = [...baseRules, ...parseRules(raw)];

  // html 基准字号：whitey 是 19px，其余 16px
  const htmlSize = cascade(rules, ["html"], "font-size") || "16px";
  const rootPx = parseFloat(htmlSize) || 16;

  const rec = {
    rootPx,
    // 文档宽度：Typora 是「基础宽度 + 宽屏时放大」两档（github 860→1024→1200）。
    // 两档都记下来：基础档由 --doc-width 输出，宽屏档由 --doc-width-wide 输出，
    // 下游用媒体查询或 min() 决定，别把 1100 这种宽屏值当成默认值 —— 那会让
    // 1366 宽度的笔记本上正文比 Typora 宽出一截。
    writeMaxWidth: cascade(rules, ["#write"], "max-width"),
    writeMaxWidthWide: cascade(rules, ["#write"], "max-width", { wide: true }),
    bodyFont: cascade(rules, ["body", "html, body", "html,body"], "font-family"),
    // 正文字号：pixyll 正文是 1.5rem、whitey 是 19px、github 是 1rem(16px)。
    // 不取这个值就没法复刻「正文比其他主题大一圈」的观感。
    bodyFontSize:
      toPx(
        cascade(rules, ["body", "html, body", "html,body"], "font-size"),
        rootPx,
      ) || `${rootPx}px`,
    bodyColor: cascade(rules, ["body", "html, body", "html,body"], "color"),
    bodyLineHeight: toLineHeight(
      cascade(rules, ["body", "html, body", "html,body"], "line-height"),
      rootPx,
      toPx(
        cascade(rules, ["body", "html, body", "html,body"], "font-size") ||
          htmlSize,
        rootPx,
      ),
    ),
    bodyTextAlign: cascade(rules, ["body", "html, body", "html,body"], "text-align"),
    headings: {},
  };

  for (const h of ["h1", "h2", "h3", "h4", "h5", "h6"]) {
    const size = cascade(rules, [h], "font-size");
    const lhRaw = cascade(rules, [h], "line-height");
    const lineHeight = toLineHeight(
      lhRaw,
      rootPx,
      // 同样是「先换算成 px」，否则 1.5rem 会被 parseFloat 成 1.5 当除数
      toPx(cascade(rules, [h], "font-size") || htmlSize, rootPx),
    );
    rec.headings[h] = {
      size,
      sizePx: toPx(size, rootPx),
      weight: cascade(rules, [h], "font-weight"),
      color: cascade(rules, [h], "color"),
      lineHeight: lineHeight || "",
      marginTop: marginOf(rules, h, "top"),
      marginTopPx: toPx(marginOf(rules, h, "top"), rootPx),
      marginBottom: marginOf(rules, h, "bottom"),
      marginBottomPx: toPx(marginOf(rules, h, "bottom"), rootPx),
      borderBottom: cascade(rules, [h], "border-bottom"),
      paddingBottom: cascade(rules, [h], "padding-bottom"),
      textAlign: cascade(rules, [h], "text-align"),
      fontStyle: cascade(rules, [h], "font-style"),
      fontFamily: cascade(rules, [h], "font-family"),
    };
  }

  rec.blocks = {
    p: {
      marginBottom: cascade(rules, ["p"], "margin-bottom"),
      marginBottomPx: toPx(cascade(rules, ["p"], "margin-bottom"), rootPx),
      lineHeight: cascade(rules, ["p"], "line-height"),
      fontSize: cascade(rules, ["p"], "font-size"),
      fontWeight: cascade(rules, ["p"], "font-weight"),
    },
    blockquote: {
      borderLeft: cascade(rules, ["blockquote"], "border-left"),
      padding: cascade(rules, ["blockquote"], "padding"),
      paddingLeft: cascade(rules, ["blockquote"], "padding-left"),
      marginLeft: cascade(rules, ["blockquote"], "margin-left"),
      color: cascade(rules, ["blockquote"], "color"),
      fontStyle: cascade(rules, ["blockquote"], "font-style"),
    },
    code: {
      background:
        cascade(rules, ["code"], "background-color") ||
        cascade(rules, ["code"], "background"),
      fontSize: cascade(rules, ["code"], "font-size"),
      padding: cascade(rules, ["code"], "padding"),
      border: cascade(rules, ["code"], "border"),
      color: cascade(rules, ["code"], "color"),
      borderRadius: cascade(rules, ["code"], "border-radius"),
      fontFamily: cascade(rules, ["code"], "font-family"),
    },
    ul: {
      paddingLeft: cascade(rules, ["ul"], "padding-left"),
      margin: cascade(rules, ["ul"], "margin"),
      listStyle:
        cascade(rules, ["ul"], "list-style") ||
        cascade(rules, ["ul"], "list-style-type"),
    },
    ol: {
      paddingLeft: cascade(rules, ["ol"], "padding-left"),
      margin: cascade(rules, ["ol"], "margin"),
    },
    table: {
      fontSize: cascade(rules, ["table"], "font-size"),
      marginBottom: cascade(rules, ["table"], "margin-bottom"),
      width: cascade(rules, ["table"], "width"),
    },
    hr: {
      height: cascade(rules, ["hr"], "height"),
      margin: cascade(rules, ["hr"], "margin"),
      background: cascade(rules, ["hr"], "background-color"),
      border: cascade(rules, ["hr"], "border"),
    },
    a: {
      color: cascade(rules, ["a"], "color"),
      textDecoration: cascade(rules, ["a"], "text-decoration"),
    },
  };

  // 正文实际字号/行高：读者看到的是 p 而不是 body。
  // pixyll 的 body 是 1.5rem 但 p 覆盖成 1.125rem/1.5，若取 body 就会
  // 把正文渲染得比 Typora 大一圈。这里以 p 为准、取不到才回退 body。
  rec.docSize = rec.blocks.p.fontSize
    ? toPx(rec.blocks.p.fontSize, rootPx)
    : rec.bodyFontSize;
  rec.docLineHeight =
    toLineHeight(rec.blocks.p.lineHeight, rootPx, rec.docSize) ||
    rec.bodyLineHeight ||
    "";

  out[theme] = rec;
}

if (!AS_CSS) {
  console.log(JSON.stringify(out, null, 2));
  process.exit(0);
}

// ---- 生成 CSS 片段 ----
const lines = [];
lines.push("/* ============================================================");
lines.push("   以下由 scripts/extract-typora-theme.mjs 生成，勿手改。");
lines.push("   数据源：Typora 内置主题 CSS（github/night/newsprint/pixyll/whitey）");
lines.push("   重新生成：node scripts/extract-typora-theme.mjs --css --out src/typora-metrics.css");
lines.push("   ============================================================ */");
lines.push("");

for (const theme of THEMES) {
  const r = out[theme];
  lines.push(`/* ---- ${theme} ---- */`);
  lines.push(`[data-theme="${theme}"] {`);
  if (r.writeMaxWidth) lines.push(`  --doc-width: ${r.writeMaxWidth};`);
  if (r.writeMaxWidthWide && r.writeMaxWidthWide !== r.writeMaxWidth)
    lines.push(`  --doc-width-wide: ${r.writeMaxWidthWide};`);
  if (r.bodyFont) lines.push(`  --ty-font-body: ${r.bodyFont};`);
  if (r.docSize) lines.push(`  --doc-size: ${r.docSize};`);
  if (r.docLineHeight && /^[\d.]+$/.test(r.docLineHeight))
    lines.push(`  --doc-line-height: ${r.docLineHeight};`);

  for (const [h, v] of Object.entries(r.headings)) {
    if (v.sizePx) lines.push(`  --ty-${h}-size: ${v.sizePx};`);
    if (v.weight) lines.push(`  --ty-${h}-weight: ${v.weight};`);
    if (v.lineHeight) lines.push(`  --ty-${h}-line-height: ${v.lineHeight};`);
    if (v.marginTopPx) lines.push(`  --ty-${h}-margin-top: ${v.marginTopPx};`);
    if (v.marginBottomPx) lines.push(`  --ty-${h}-margin-bottom: ${v.marginBottomPx};`);
    if (v.borderBottom && v.borderBottom !== "none")
      lines.push(`  --ty-${h}-border: ${v.borderBottom};`);
    if (v.paddingBottom && v.paddingBottom !== "0")
      lines.push(`  --ty-${h}-padding-bottom: ${v.paddingBottom};`);
    if (v.textAlign) lines.push(`  --ty-${h}-align: ${v.textAlign};`);
    if (v.fontStyle) lines.push(`  --ty-${h}-style: ${v.fontStyle};`);
    if (v.color) lines.push(`  --ty-${h}-color: ${v.color};`);
  }

  const b = r.blocks;
  if (b.p.marginBottomPx) lines.push(`  --ty-p-margin: ${b.p.marginBottomPx};`);
  if (b.p.fontWeight) lines.push(`  --ty-p-weight: ${b.p.fontWeight};`);
  if (b.blockquote.borderLeft) lines.push(`  --ty-quote-border: ${b.blockquote.borderLeft};`);
  if (b.blockquote.padding) lines.push(`  --ty-quote-padding: ${b.blockquote.padding};`);
  if (b.blockquote.paddingLeft)
    lines.push(`  --ty-quote-padding-left: ${b.blockquote.paddingLeft};`);
  if (b.blockquote.marginLeft) lines.push(`  --ty-quote-margin-left: ${b.blockquote.marginLeft};`);
  if (b.blockquote.color) lines.push(`  --ty-quote-color: ${b.blockquote.color};`);
  if (b.blockquote.fontStyle) lines.push(`  --ty-quote-style: ${b.blockquote.fontStyle};`);
  if (b.code.fontSize) lines.push(`  --ty-code-size: ${b.code.fontSize};`);
  if (b.code.padding) lines.push(`  --ty-code-padding: ${b.code.padding};`);
  if (b.code.border) lines.push(`  --ty-code-border: ${b.code.border};`);
  if (b.code.borderRadius) lines.push(`  --ty-code-radius: ${b.code.borderRadius};`);
  if (b.code.color) lines.push(`  --ty-code-color: ${b.code.color};`);
  if (b.code.background) lines.push(`  --ty-code-bg: ${b.code.background};`);
  if (b.ul.paddingLeft) lines.push(`  --ty-ul-padding: ${b.ul.paddingLeft};`);
  if (b.ul.margin) lines.push(`  --ty-ul-margin: ${b.ul.margin};`);
  if (b.ul.listStyle) lines.push(`  --ty-ul-style: ${b.ul.listStyle};`);
  if (b.table.marginBottom) lines.push(`  --ty-table-margin: ${b.table.marginBottom};`);
  if (b.hr.height) lines.push(`  --ty-hr-height: ${b.hr.height};`);
  if (b.hr.margin) lines.push(`  --ty-hr-margin: ${b.hr.margin};`);
  if (b.hr.background) lines.push(`  --ty-hr-bg: ${b.hr.background};`);
  if (b.a.color) lines.push(`  --ty-link-color: ${b.a.color};`);
  if (r.bodyTextAlign === "justify") lines.push(`  --doc-justify: justify;`);
  lines.push("}");
  lines.push("");
}

const text = lines.join("\n");

// --out 指定时直接写文件（改完 Typora 主题跑一次即可）
const outArg = args.indexOf("--out");
if (outArg >= 0) {
  const dest = args[outArg + 1];
  fs.writeFileSync(dest, text, "utf8");
  console.error(`已写入 ${dest}（${THEMES.length} 套主题）`);
} else {
  console.log(text);
}
