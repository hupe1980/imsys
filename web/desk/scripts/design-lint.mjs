// The stack's design lint. The desk and the simulator console take every colour, duration and
// font size from the stack's tokens; the desk takes every word and accessible name from its
// catalogue (src/words.ts). The stack's own files are copies and never edited here.
// GWA_DESK_ROOT points the lint at a planted copy, to see that it fails.
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import ts from "typescript";

const root = process.env.GWA_DESK_ROOT ?? resolve(import.meta.dirname, "..");
const src = join(root, "src");
const tools = resolve(root, "../../tools");
const problems = [];

// A new copy of the stack's files brings its new sums here.
const copies = {
  "stack.css": "d7a372292c8883af2a484a425a88f5fcf7df77947de4ecb8bd00a78f9b7d2843",
  "Icon.tsx": "286decef7325cd409e634e578c6b23236f1a21df190de240b1ed9fd5060903a4",
};
const upstream = resolve(import.meta.dirname, "../../../../open-utility-stack/design");
for (const [name, sum] of Object.entries(copies)) {
  const copy = readFileSync(join(src, "design", name));
  if (createHash("sha256").update(copy).digest("hex") !== sum)
    problems.push(`src/design/${name}: not the stack's file; copy it again`);
  if (existsSync(join(upstream, name)) && !copy.equals(readFileSync(join(upstream, name))))
    problems.push(`src/design/${name}: the stack's design has changed; copy it again`);
}
// The simulator console serves one style sheet: the stack's, whole, then its own rules.
const stack = readFileSync(join(src, "design/stack.css"), "utf8");
const consoleCss = join(tools, "sim-console/web/app.css");
const served = existsSync(consoleCss) ? readFileSync(consoleCss, "utf8") : stack;
if (!served.startsWith(stack))
  problems.push("tools/sim-console/web/app.css: does not start with src/design/stack.css, whole");

const palette =
  "slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose|black|white";
const rules = [
  [/["'`[(:\s]#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})\b(?![/?])/, "a raw colour"],
  [/\b(rgba?|hsla?|oklch|oklab|lab|lch)\(/, "a raw colour"],
  [new RegExp(`\\b(bg|text|border|fill|stroke|ring|outline)-(${palette})\\b`), "a raw colour"],
  [/\b\d+(\.\d+)?ms\b/, "a raw duration; use --dur-fade or --dur-move"],
  [/\b(duration|delay)-(\d|\[)/, "a raw duration; use --dur-fade or --dur-move"],
  [/\btext-(xs|sm|base|lg|xl|[2-9]xl)\b|\btext-\[\d/, "a font size off the type ramp"],
  [/font-size:(?!\s*var\(--text-)|fontSize/, "a font size off the type ramp"],
  [/\bfont-(thin|light|medium|bold|extrabold|black)\b/, "Regular and Semibold only"],
  [/\b(uppercase|tracking-)|letter-spacing/, "no all-caps and no letter-spacing"],
];

function walk(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === "design" ? [] : walk(path);
    return /\.(tsx?|css)$/.test(entry.name) && !/\.test\.|\.d\.ts$/.test(entry.name) ? [path] : [];
  });
}
const pages = existsSync(tools)
  ? readdirSync(tools).flatMap((tool) => {
      const web = join(tools, tool, "web");
      return existsSync(web) ? readdirSync(web).map((name) => join(web, name)) : [];
    })
  : [];

const named = new Set(["aria-label", "title", "placeholder", "alt", "label"]);
const spoken = /\p{L}{2,}/u;

for (const file of [...walk(src), ...pages]) {
  let text = readFileSync(file, "utf8");
  if (file === consoleCss) text = text.slice(stack.length);
  const report = (line, why) => problems.push(`${relative(root, file)}:${line}: ${why}`);
  text.split("\n").forEach((line, n) => {
    // A comment may name what it forbids.
    if (/^\s*(\/\/|\*|\/\*)/.test(line)) return;
    // `#123` in the catalogue is an order number.
    for (const [rule, why] of rules)
      if (rule.test(line) && !(why === "a raw colour" && file.endsWith("words.ts")))
        report(n + 1, why);
  });
  // The gallery's captions are for the people who build the desk, and are its own.
  if (!file.endsWith(".tsx") || /^(Gallery|test-support)\.tsx$/.test(basename(file))) continue;
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const at = (node) => source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
  const words = (node) => {
    if (!node) return "";
    if (ts.isJsxExpression(node)) return words(node.expression);
    if (ts.isStringLiteralLike(node)) return node.text;
    if (ts.isTemplateExpression(node))
      return node.head.text + node.templateSpans.map((s) => s.literal.text).join(" ");
    if (ts.isConditionalExpression(node)) return `${words(node.whenTrue)} ${words(node.whenFalse)}`;
    return "";
  };
  (function visit(node) {
    // A command to type is the same in every language.
    if (ts.isJsxElement(node) && node.openingElement.tagName.getText() === "code") return;
    const child = ts.isJsxText(node)
      ? node.text
      : ts.isJsxExpression(node) && !ts.isJsxAttribute(node.parent)
        ? words(node)
        : "";
    // The market's document numbers read the same in both languages.
    if (spoken.test(child.replace(/TR-03109-1 v|TR v/g, "")))
      report(at(node), "a word outside the catalogue; use words.ts");
    if (
      ts.isJsxAttribute(node) &&
      named.has(node.name.getText()) &&
      spoken.test(words(node.initializer))
    )
      report(at(node), `a hard-coded ${node.name.getText()}; use words.ts`);
    ts.forEachChild(node, visit);
  })(source);
}

if (problems.length) {
  console.error(`design-lint: ${problems.length} problem(s)`);
  for (const problem of problems) console.error(`  ${problem}`);
  process.exit(1);
}
console.log("design-lint: tokens, type ramp, catalogue and the stack's own files");
