// Capture the GWA desk for the README and the guide, in light and dark.
// Run: uv run xtask/run-consoles.py --fleet -- node xtask/screenshots.cjs
// Needs Playwright for Node and `cwebp` on PATH. Writes site/static/img/desk-*.webp and emt-*.webp.
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

const out = path.resolve(__dirname, "../site/static/img");
const shots = [
  // name, console, hash, viewport
  ["orders", "GWA_UI", "#orders", { width: 1280, height: 820 }],
  ["order", "GWA_UI", "#order/1", { width: 1280, height: 1100 }],
  ["new-order", "GWA_UI", "#new", { width: 1280, height: 860 }],
  ["gateway", "GWA_UI", "#gateway/0e5453540000000001", { width: 1280, height: 900 }],
  ["phone", "GWA_UI", "#orders", { width: 390, height: 844 }],
  ["phone-order", "GWA_UI", "#order/1", { width: 390, height: 1400 }],
  ["emt", "EMT_UI", "#deliveries", { width: 1280, height: 900 }],
];

(async () => {
  fs.mkdirSync(out, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
  try {
    for (const scheme of ["light", "dark"]) {
      for (const [name, role, hash, viewport] of shots) {
        // Phones show the light scheme only; the simulator consoles have no dark theme.
        if ((name.startsWith("phone") || role === "EMT_UI") && scheme === "dark") continue;
        const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme });
        const page = await ctx.newPage();
        // The access link signs the tab in; the view follows once signed in.
        await page.goto(process.env[role]);
        if (role === "GWA_UI") {
          await page.getByRole("heading", { name: "Orders" }).waitFor();
          await page.evaluate((h) => {
            location.hash = h;
          }, hash);
          await page.locator('#main[aria-busy="false"] h1').waitFor();
        } else {
          await page.evaluate((h) => {
            location.hash = h;
          }, hash);
          await page.getByRole("heading", { name: "Latest delivery" }).waitFor();
        }
        // Times change on every run; the picture shows the layout, not the clock.
        await page.locator("header time").evaluate((el) => {
          el.textContent = "Updated 09:30:00 UTC";
        }).catch(() => {});
        const png = path.join(out, `${role === "EMT_UI" ? "" : "desk-"}${name}-${scheme}.png`);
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
