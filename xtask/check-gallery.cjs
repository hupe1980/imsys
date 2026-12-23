// Every component of the desk in every state, at /dev/gallery on the desk's development server:
// no axe violation of any impact in light, dark and more contrast, in German and English, and no
// sideways scrolling at 320 px. Needs Playwright and @axe-core/playwright for Node, no database.
const assert = require("node:assert/strict");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const { chromium } = require("playwright");
const { AxeBuilder } = require("@axe-core/playwright");

const desk = path.resolve(__dirname, "../web/desk");
const schemes = [
  { colorScheme: "light", contrast: "no-preference" },
  { colorScheme: "dark", contrast: "no-preference" },
  { colorScheme: "light", contrast: "more" },
  { colorScheme: "dark", contrast: "more" },
];

(async () => {
  const vite = await import(pathToFileURL(path.join(desk, "node_modules/vite/dist/node/index.js")));
  const server = await vite.createServer({ root: desk, server: { host: "127.0.0.1", port: 0 }, logLevel: "warn" });
  await server.listen();
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
  try {
    const url = `http://127.0.0.1:${server.httpServer.address().port}/dev/gallery`;
    for (const locale of ["de-DE", "en-US"])
      for (const scheme of schemes) {
        const ctx = await browser.newContext({ locale, ...scheme, reducedMotion: "reduce" });
        const page = await ctx.newPage();
        const errors = [];
        page.on("pageerror", (e) => errors.push(e.message));
        page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
        await page.goto(url);
        await page.getByRole("heading", { name: "Component gallery" }).waitFor();
        const name = `${locale} ${scheme.colorScheme} contrast ${scheme.contrast}`;
        const scan = async (what) => {
          const { violations } = await new AxeBuilder({ page }).analyze();
          assert.deepEqual(
            violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`),
            [],
            `${name}, ${what}`,
          );
        };
        await scan("components");
        await page.getByRole("button", { name: locale === "de-DE" ? "Auftrag auslösen" : "Dispatch order" }).click();
        await page.getByRole("alertdialog").waitFor();
        await scan("the question before a dispatch");
        await page.keyboard.press("Escape");
        await page.setViewportSize({ width: 320, height: 800 });
        assert(await page.evaluate(() => document.body.scrollWidth <= innerWidth), `${name}: overflows at 320 px`);
        assert.deepEqual(errors, [], name);
        await ctx.close();
      }
    console.log("Gallery passed: no axe violation in two languages, light, dark and more contrast; reflows at 320 px.");
  } finally {
    await browser.close();
    await server.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
