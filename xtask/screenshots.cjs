// Capture the GWA desk for the README and the guide, in light and dark.
// Run: uv run xtask/run-consoles.py --fleet -- node xtask/screenshots.cjs
// Needs Playwright for Node and `cwebp` on PATH. Writes site/static/img/desk-*.webp,
// emt-*.webp and site/static/social.png.
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

const out = path.resolve(__dirname, "../site/static/img");
const shots = [
  // name, console, hash, viewport
  ["orders", "GWA_UI", "#orders", { width: 1440, height: 900 }],
  ["order", "GWA_UI", "#order/1", { width: 1440, height: 1100 }],
  ["limit", "GWA_UI", "#orders?kind=limit", { width: 1440, height: 900 }],
  ["new-order", "GWA_UI", "#new", { width: 1440, height: 900 }],
  ["gateway", "GWA_UI", "#gateway/0e5453540000000002", { width: 1440, height: 1480 }],
  ["gateways", "GWA_UI", "#routes", { width: 1440, height: 640 }],
  ["phone", "GWA_UI", "#orders", { width: 390, height: 844 }],
  ["phone-order", "GWA_UI", "#order/1", { width: 390, height: 1400 }],
  ["emt", "EMT_UI", "#deliveries", { width: 1440, height: 900 }],
];

// The card link previews show: the product's name above its gateway directory.
async function social(browser) {
  const shot = fs.readFileSync(path.join(out, "desk-gateways-light.webp")).toString("base64");
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
  await page.setContent(`<style>
    body { margin: 0; height: 630px; overflow: hidden; background: #f5f5f7; color: #1d1d1f;
      font-family: -apple-system, "Segoe UI", sans-serif; }
    p { margin: 0; padding: 44px 64px 0; font-size: 34px; font-weight: 600; color: #0b6e66; }
    h1 { margin: 10px 64px 30px; font-size: 52px; white-space: nowrap; line-height: 1.05; }
    img { display: block; width: 1072px; margin: 0 64px; border-radius: 14px 14px 0 0; border: 1px solid #dcdcde; }
  </style><p>imsys</p><h1>Smart meter gateway administration in Rust</h1>
  <img src="data:image/webp;base64,${shot}">`);
  await page.locator("img").evaluate((img) => img.decode());
  await page.screenshot({ path: path.join(out, "../social.png") });
}

(async () => {
  fs.mkdirSync(out, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
  try {
    for (const scheme of ["light", "dark"]) {
      for (const [name, role, hash, viewport] of shots) {
        // Phones and the metering data system are shown in the light scheme only.
        if ((name.startsWith("phone") || role === "EMT_UI") && scheme === "dark") continue;
        const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: scheme, locale: "en-GB", reducedMotion: "reduce" });
        const page = await ctx.newPage();
        // The access link signs the tab in; the view follows once signed in.
        await page.goto(process.env[role]);
        if (role === "GWA_UI") {
          await page.getByRole("heading", { name: "Orders" }).waitFor();
          await page.evaluate((h) => {
            location.hash = h;
          }, hash);
          await page.locator('#main[aria-busy="false"] h1').waitFor();
          if (name === "limit") {
            await page.locator("tbody tr").first().getByRole("link").click();
            await page.getByRole("heading", { name: "Limit in force" }).waitFor();
          }
        } else {
          await page.evaluate((h) => {
            location.hash = h;
          }, hash);
          await page.getByRole("heading", { name: "Latest delivery" }).waitFor();
        }
        // Times change on every run; the picture shows the layout, not the clock.
        await page.locator("header time").evaluate((el, zone) => {
          el.textContent = "Updated 09:30:00 " + zone;
        }, role === "EMT_UI" ? "UTC" : "CET").catch(() => {});
        const png = path.join(out, `${role === "EMT_UI" ? "" : "desk-"}${name}-${scheme}.png`);
        await page.screenshot({ path: png });
        execFileSync("cwebp", ["-quiet", "-q", "82", png, "-o", png.replace(/\.png$/, ".webp")]);
        fs.unlinkSync(png);
        await ctx.close();
      }
    }
    await social(browser);
  } finally {
    await browser.close();
  }
  console.log(`Screenshots written to ${out}`);
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
