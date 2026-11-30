// Capture the GWA desk for the README and the guide, in light and dark.
// Run: uv run scripts/run-consoles.py --fleet -- node scripts/screenshots.cjs
// Needs Playwright for Node and `cwebp` on PATH. Writes site/static/img/desk-*.webp.
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

const out = path.resolve(__dirname, "../site/static/img");
const shots = [
  // name, hash, viewport
  ["queue", "#queue", { width: 1280, height: 820 }],
  ["read", "#job/1", { width: 1280, height: 1180 }],
  ["gateway", "#gateway/0e5453540000000001", { width: 1280, height: 900 }],
  ["phone", "#queue", { width: 390, height: 844 }],
  ["phone-read", "#job/1", { width: 390, height: 1400 }],
];

(async () => {
  fs.mkdirSync(out, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
  try {
    for (const scheme of ["light", "dark"]) {
      for (const [name, hash, viewport] of shots) {
        if (name.startsWith("phone") && scheme === "dark") continue;
        const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme });
        const page = await ctx.newPage();
        // The access link signs the tab in; the view follows once signed in.
        await page.goto(process.env.GWA_UI);
        await page.getByRole("heading", { name: "Read queue" }).waitFor();
        await page.evaluate((h) => {
          location.hash = h;
        }, hash);
        await page.locator('#main[aria-busy="false"] h1').waitFor();
        // Times change on every run; the picture shows the layout, not the clock.
        await page.locator("header time").evaluate((el) => {
          el.textContent = "Updated 09:30:00 UTC";
        }).catch(() => {});
        const png = path.join(out, `desk-${name}-${scheme}.png`);
        await page.screenshot({ path: png });
        execFileSync("cwebp", ["-quiet", "-q", "82", png, "-o", png.replace(/\.png$/, ".webp")]);
        fs.unlinkSync(png);
        await ctx.close();
      }
    }
  } finally {
    await browser.close();
  }
  console.log(`Screenshots written to ${out}`);
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
