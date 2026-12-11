// Run under xtask/run-consoles.py with Playwright installed for Node.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");
const { AxeBuilder } = require("@axe-core/playwright");

async function verify(browser) {
  const ctx = await browser.newContext();
  const errors = [];
  async function open(role, heading) {
    const page = await ctx.newPage();
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(process.env[role]);
    await page.getByRole("heading", { name: heading, exact: true }).waitFor();
    assert(!page.url().includes("access="));
    return page;
  }
  async function enterByKeyboard(page, target) {
    await target.waitFor();
    for (let n = 0; n < 64; n++) {
      if (await target.evaluate((el) => document.activeElement === el)) {
        await page.keyboard.press("Enter");
        return;
      }
      await page.keyboard.press("Tab");
    }
    assert.fail("Could not reach " + (await target.innerText()) + " using Tab");
  }
  async function api(url, path, body, auth = true, extra = {}) {
    const u = new URL(url),
      headers = { "Content-Type": "application/json", ...extra };
    if (auth) headers.Authorization = "Bearer " + u.hash.slice(8);
    return ctx.request.fetch(u.origin + "/api/" + path, {
      method: body ? "POST" : "GET",
      headers,
      data: body,
    });
  }
  // REF-3: the client reference travels in the body and in Idempotency-Key.
  const submitOrder = (reference, window_start = 0) =>
    api(
      process.env.GWA_UI,
      "v1/orders",
      { client_reference: reference, recipient, revision: 1, kind: "historic", window_start },
      true,
      { "Idempotency-Key": JSON.stringify(reference) },
    );
  const meter = await open("MME_UI", "Meter register");
  const gateway = await open("SMGW_UI", "Gateway status");
  const gwa = await open("GWA_UI", "Orders");
  assert.equal(
    (await api(process.env.GWA_UI, "v1/orders", null, false)).status(),
    401,
  );
  const foreign = await ctx.request.get(
    new URL(process.env.GWA_UI).origin + "/api/v1/orders",
    {
      headers: {
        Authorization: "Bearer " + new URL(process.env.MME_UI).hash.slice(8),
      },
    },
  );
  assert.equal(foreign.status(), 401);
  const latest = async () =>
    (await (await api(process.env.MME_UI, "meter")).json()).readings.at(-1);
  const start = await latest();
  await meter.getByLabel("Wh per interval").fill("8.2");
  await meter.getByLabel("15-minute intervals").fill("2");
  await meter.getByRole("button", { name: "Advance meter" }).click();
  await meter
    .getByRole("status")
    .filter({ hasText: "Meter advanced" })
    .waitFor();
  assert.deepEqual(await latest(), {
    utc: start.utc + 1800,
    dwh: start.dwh + 164,
  });
  assert.equal(
    (
      await api(process.env.MME_UI, "meter/advance", {
        expected: start.utc,
        delta: 10,
        count: 2,
      })
    ).status(),
    409,
  );
  await meter.locator("nav").getByText("Consumer display").click();
  await meter.getByRole("heading", { name: "History unavailable" }).waitFor();
  await meter.getByLabel("Period", { exact: true }).selectOption("week");
  await meter.getByRole("button", { name: "Show consumption" }).click();
  await meter.waitForURL(/period=week/);

  await gateway.getByRole("button", { name: "Pause reception" }).click();
  await gateway.getByRole("button", { name: "Resume reception" }).waitFor();
  await gwa.getByRole("link", { name: "Pending", exact: true }).click();
  await gwa
    .locator(".tabs a[aria-current=page]")
    .filter({ hasText: "Pending" })
    .waitFor();
  await gwa.locator("tbody tr").first().getByRole("link").click();
  await gwa.getByRole("button", { name: "Dispatch order" }).waitFor();
  const retryId = new URL(gwa.url()).hash.match(/order\/(\d+)/)[1];
  const admin = require("node:child_process").execFileSync;
  const recipient = "0e5453540000000001";
  async function asEmployee(name, role) {
    const credential = admin(
      process.env.IMSYS_GWAD,
      ["grant", name, role, recipient],
      { encoding: "utf8" },
    ).trim();
    const p = await ctx.newPage();
    p.on("pageerror", (e) => errors.push(e.message));
    await p.goto(gwa.url());
    await p.getByLabel("Employee credential").fill(credential);
    await p.getByRole("button", { name: "Sign in", exact: true }).click();
    await p
      .getByText(
        name + " · " + (role === "dispatcher" ? "Dispatcher" : "Viewer"),
      )
      .waitFor();
    return p;
  }
  const shift = await asEmployee("first-shift", "dispatcher");
  const busy =
    "This order is busy. Retry the same dispatch decision in one second.";
  await shift.route(
    "**/dispatches",
    (route) =>
      route.fulfill({
        status: 503,
        headers: { "Retry-After": "1" },
        body: busy,
      }),
    { times: 1 },
  );
  await shift.getByRole("button", { name: "Dispatch order" }).click();
  await shift.getByText(busy, { exact: true }).waitFor();
  // Simulate a lost response after the server durably accepted the decision.
  await shift.route(
    "**/dispatches",
    async (route) => {
      const accepted = await route.fetch();
      assert.equal(accepted.status(), 202);
      assert.equal(
        accepted.headers().location,
        `/api/v1/orders/${retryId}/dispatches/1`,
      );
      await route.abort("connectionreset");
    },
    { times: 1 },
  );
  await enterByKeyboard(
    shift,
    shift.getByRole("button", { name: "Dispatch order" }),
  );
  await shift
    .getByRole("alert")
    .filter({ hasText: "Dispatch acknowledgment unavailable" })
    .waitFor();
  await enterByKeyboard(
    shift,
    shift.getByRole("button", { name: "Dispatch order" }),
  );
  await shift.getByRole("heading", { name: "Dispatch receipt #1" }).waitFor();
  await shift.waitForFunction(
    () => document.activeElement.id === "receipt-heading",
  );
  await shift.close();

  async function untilReceipt(predicate, orderId = retryId) {
    const deadline = Date.now() + 35000;
    while (Date.now() < deadline) {
      const response = await api(
        process.env.GWA_UI,
        `v1/orders/${orderId}/dispatches/1`,
      );
      assert(response.ok());
      const r = await response.json();
      if (predicate(r)) return r;
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
    assert.fail("Receipt never reached expected state");
  }
  await untilReceipt((r) => r.attempts === 1);
  admin(process.env.IMSYS_GWAD, ["revoke", "first-shift"]);
  const stopped = await untilReceipt((r) => r.state === "stopped");
  assert.equal(stopped.reason, "authority_changed");
  assert.equal(stopped.attempts, 1);
  // The other dispatcher still has generation zero on screen.
  await enterByKeyboard(
    gwa,
    gwa.getByRole("button", { name: "Dispatch order" }),
  );
  await gwa.getByRole("heading", { name: "Dispatch receipt #1" }).waitFor();
  await gwa
    .getByText("The authorizing employee’s grant or assignment changed.")
    .waitFor();
  const interrupted = await (
    await api(process.env.GWA_UI, "v1/orders/" + retryId)
  ).json();
  assert.equal(interrupted.receipts.length, 1);
  assert.equal(interrupted.receipt.employee, "first-shift");
  assert.equal(interrupted.attempts[0].receipt, 1);
  const observer = await asEmployee("shift-viewer", "viewer");
  await observer
    .getByText("The authorizing employee’s grant or assignment changed.")
    .waitFor();
  assert.equal(
    await observer
      .getByRole("button", { name: "Authorize another dispatch" })
      .count(),
    0,
  );
  await observer.close();
  admin(process.env.IMSYS_GWAD, ["revoke", "shift-viewer"]);
  await enterByKeyboard(gwa, gwa.getByRole("link", { name: "← Orders" }));
  await gwa.reload();
  const filter = gwa.getByLabel("Dispatch status");
  await filter.focus();
  await gwa.keyboard.press("s");
  await enterByKeyboard(gwa, gwa.getByRole("button", { name: "Find orders" }));
  await gwa.waitForURL(/dispatch_state=stopped/);
  await enterByKeyboard(
    gwa,
    gwa
      .getByRole("link", { name: "#" + retryId, exact: true })
      .and(gwa.locator('a[href*="dispatch_state=stopped"]')),
  );
  await gateway.getByRole("button", { name: "Resume reception" }).click();
  await gateway.getByRole("button", { name: "Pause reception" }).waitFor();
  await enterByKeyboard(
    gwa,
    gwa.getByRole("button", { name: "Authorize another dispatch" }),
  );
  await gwa.getByRole("heading", { name: "Dispatch receipt #2" }).waitFor();
  await gwa.getByRole("heading", { name: "Delivery" }).waitFor();
  await enterByKeyboard(
    gwa,
    gwa.getByRole("link", { name: "Receipt #1", exact: true }).first(),
  );
  await gwa.getByRole("heading", { name: "Dispatch authorization" }).waitFor();
  await gwa
    .getByText("The authorizing employee’s grant or assignment changed.")
    .waitFor();
  await enterByKeyboard(
    gwa,
    gwa.getByRole("link", { name: "← Order #" + retryId, exact: true }),
  );
  await enterByKeyboard(gwa, gwa.getByRole("link", { name: "← Orders" }));
  assert.match(gwa.url(), /dispatch_state=stopped/);
  await gwa.getByText("No orders match this view.").waitFor();

  await gwa
    .getByRole("link", { name: "Gateway directory", exact: true })
    .click();
  const search = gwa.getByLabel("Gateway name or recipient");
  await search.fill("not commissioned");
  await search.press("Enter");
  await gwa
    .getByText("No gateways match these filters.", { exact: false })
    .waitFor();
  await search.fill("dem");
  await gwa.getByLabel("Inventory status").selectOption("active");
  await search.press("Enter");
  await gwa
    .getByRole("status")
    .filter({ hasText: "1 gateway on this page" })
    .waitFor();
  const result = gwa.getByRole("link", { name: "Demo gateway", exact: true });
  await enterByKeyboard(gwa, result);
  await gwa.getByRole("heading", { name: "Revision history" }).waitFor();
  const fromDetails = gwa.url();
  await enterByKeyboard(
    gwa,
    gwa.getByRole("link", { name: "Orders for this gateway" }),
  );
  const gatewayOrder = gwa.locator("tbody tr").first().getByRole("link");
  await enterByKeyboard(gwa, gatewayOrder);
  await gwa.getByText("Submitted revision", { exact: true }).waitFor();
  await enterByKeyboard(gwa, gwa.getByRole("link", { name: "← Orders" }));
  await enterByKeyboard(
    gwa,
    gwa.getByRole("link", { name: "← Gateway details" }),
  );
  await gwa.getByRole("heading", { name: "Revision history" }).waitFor();
  assert.equal(gwa.url(), fromDetails);
  await enterByKeyboard(
    gwa,
    gwa.getByRole("link", { name: "← Gateway directory" }),
  );
  await result.waitFor();
  assert.equal(await search.inputValue(), "dem");
  assert.equal(await gwa.getByLabel("Inventory status").inputValue(), "active");
  await result.press("Enter");
  await gwa.getByRole("link", { name: "New order", exact: true }).click();
  const first = new Date(start.utc * 1000).toISOString().slice(0, 16);
  await gwa.getByLabel("First quarter-hour").fill(first);
  await gwa.getByRole("button", { name: "Place order" }).click();
  await gwa.getByRole("button", { name: "Dispatch order" }).click();
  await gwa.getByRole("heading", { name: "Delivery" }).waitFor();
  // The values reach the EMT, signed by the gateway; the desk shows none.
  assert.doesNotMatch(await gwa.locator("main").textContent(), /Wh|Import/);
  const emt = await open("EMT_UI", "Deliveries");
  const rows = emt
    .locator("section")
    .filter({ has: emt.getByRole("heading", { name: "Latest delivery" }) })
    .locator("tbody tr");
  // The console refreshes itself; wait for this order's window to arrive.
  const firstSlot = new Date(start.utc * 1000).toISOString().replace("T", " ").replace(".000Z", " UTC");
  await rows.first().getByRole("cell", { name: firstSlot, exact: true }).waitFor();
  assert.equal(await rows.count(), 3);
  assert.equal(
    await rows.last().locator("td").nth(1).textContent(),
    ((start.dwh + 164) / 10).toFixed(1),
  );
  await gateway.locator("nav").getByText("Event journal").click();
  await gateway
    .getByRole("cell", { name: "Reading meter", exact: true })
    .first()
    .waitFor();
  if (process.env.SCREENSHOT_DIR) {
    for (const [page, name, hash] of [
      [meter, "meter", "register"],
      [gateway, "gateway", "overview"],
      [gwa, "operator", "orders"],
    ]) {
      await page.evaluate((h) => {
        location.hash = h;
      }, hash);
      await page.locator("nav [aria-current=page]").waitFor();
      await page.waitForFunction(
        () =>
          document.querySelector("#view").getAttribute("aria-busy") === "false",
      );
      await page.screenshot({
        path: require("node:path").join(
          process.env.SCREENSHOT_DIR,
          name + ".png",
        ),
      });
    }
  }
  for (const p of [meter, gateway, gwa]) {
    await p.setViewportSize({ width: 375, height: 780 });
    assert(
      await p.evaluate(() => document.body.scrollWidth <= innerWidth),
      "Page overflows at 375px",
    );
    await p.keyboard.press("Control+Home");
    await p.locator(".skip").focus();
    await p.keyboard.press("Enter");
    assert(
      await p.locator("#main").evaluate((el) => document.activeElement === el),
    );
  }
  // Withdrawal of a provisioned identity while an authorized attempt is in flight.
  await gateway.locator("nav").getByText("Gateway status").click();
  await gateway.getByRole("button", { name: "Pause reception" }).click();
  await gateway.getByRole("button", { name: "Resume reception" }).waitFor();
  const identityOrder = await (
    await submitOrder("desk-bundle-repair")
  ).json();
  assert.equal(
    (
      await api(process.env.GWA_UI, `v1/orders/${identityOrder.id}/dispatches`, {
        after: 0,
      })
    ).status(),
    202,
  );
  await untilReceipt((r) => r.attempts === 1, identityOrder.id);
  const policyPath = process.env.GWAD_PROVISIONING;
  const originalPolicy = fs.readFileSync(policyPath, "utf8");
  const changedPolicy = JSON.parse(originalPolicy);
  changedPolicy.bundles = changedPolicy.bundles.filter(
    (b) => b.recipient !== recipient,
  );
  const setPolicy = (json) => {
    fs.writeFileSync(policyPath + ".browser-review", json);
    fs.renameSync(policyPath + ".browser-review", policyPath);
  };
  try {
    setPolicy(JSON.stringify(changedPolicy));
    const stopped = await untilReceipt(
      (r) => r.state === "stopped",
      identityOrder.id,
    );
    assert.equal(stopped.reason, "target_changed");
    assert.equal(stopped.attempts, 1);
    await gwa.goto(
      new URL(process.env.GWA_UI).origin + "/#order/" + identityOrder.id,
    );
    await gwa
      .getByText("Ask the commissioning administrator", { exact: false })
      .waitFor();
    assert.equal(
      await gwa
        .getByRole("button", { name: "Authorize another dispatch" })
        .count(),
      0,
    );
  } finally {
    setPolicy(originalPolicy);
  }
  await gateway.getByRole("button", { name: "Resume reception" }).click();
  await gwa.getByRole("button", { name: /Refresh/ }).click();
  await gwa.getByRole("button", { name: "Authorize another dispatch" }).click();
  await gwa.getByRole("heading", { name: "Delivery" }).waitFor();

  // Exercise keyset navigation where fresh writes and older orders coexist.
  let last;
  for (let i = 0; i < 52; i++) {
    const response = await submitOrder("page-" + i);
    assert(response.ok());
    last = await response.json();
  }
  const completedReceipts = await (
    await api(process.env.GWA_UI, "v1/orders?dispatch_state=completed")
  ).json();
  assert(
    completedReceipts.orders.some(
      (j) => j.id === retryId && j.receipt.number === 2,
    ),
  );
  assert.equal(
    (
      await (
        await api(process.env.GWA_UI, "v1/orders?dispatch_state=stopped")
      ).json()
    ).orders.length,
    0,
  );
  await gwa.locator("nav").getByText("Orders").click();
  await gwa.getByRole("link", { name: "Older orders →" }).click();
  await gwa.getByRole("link", { name: "← Newer orders" }).waitFor();
  const older = await gwa.locator("tbody tr").first().innerText();
  await gwa.locator("tbody tr").first().getByRole("link").click();
  await gwa.getByRole("link", { name: "← Orders" }).click();
  await gwa.getByRole("link", { name: "← Newer orders" }).waitFor();
  assert.equal(await gwa.locator("tbody tr").first().innerText(), older);
  await gwa.getByRole("link", { name: "← Newer orders" }).click();
  await gwa.getByRole("link", { name: "#" + last.id, exact: true }).click();
  const dir = process.env.IMSYS_LAB_DIR;
  const initial = path.join(dir, "initial.manifest.json");
  const original = JSON.parse(fs.readFileSync(initial, "utf8")).find(
    (r) => r.recipient === recipient,
  );
  function apply(entries, requestId, reason) {
    const manifest = path.join(dir, requestId + ".json");
    const review = path.join(dir, requestId + ".review.json");
    fs.writeFileSync(manifest, JSON.stringify(entries));
    fs.writeFileSync(
      review,
      admin(process.env.IMSYS_GWAD, ["inventory", "preview", manifest]),
    );
    return JSON.parse(
      admin(process.env.IMSYS_GWAD, [
        "inventory",
        "apply",
        review,
        requestId,
        "--reason",
        reason,
      ]),
    );
  }
  apply(
    [{ ...original, name: "East workshop" }],
    "desk-rename",
    "Move dispatcher handoff to east workshop",
  );
  await gwa.getByRole("button", { name: /Refresh/ }).click();
  await gwa
    .getByRole("heading", { name: "Gateway revision changed" })
    .waitFor();
  assert.equal(
    await gwa.getByRole("button", { name: "Dispatch order" }).count(),
    0,
  );
  assert.equal(
    (
      await api(process.env.GWA_UI, `v1/orders/${last.id}/dispatches`, { after: 0 })
    ).status(),
    409,
  );
  await gwa.getByText("Review replacement revision").click();
  await gwa.getByLabel("Reason").fill("Quarterly renewal");
  assert.equal(
    (
      await api(process.env.GWA_UI, `v1/orders/${last.id}/supersede`, {
        reason: "Stale review",
        revision: 1,
      })
    ).status(),
    409,
  );
  await gwa.getByRole("button", { name: "Place successor order" }).click();
  await gwa.getByText("Previous order", { exact: true }).waitFor();
  await gwa.getByRole("link", { name: "#" + last.id, exact: true }).click();
  await gwa.getByText("Quarterly renewal", { exact: true }).waitFor();
  const superseded = await (
    await api(process.env.GWA_UI, "v1/orders/" + last.id)
  ).json();
  assert.equal(superseded.replaced_by, "demo-dispatcher");
  const nextJob = await (
    await api(process.env.GWA_UI, "v1/orders/" + superseded.successor)
  ).json();
  assert.equal(nextJob.created_by, "demo-dispatcher");
  assert.equal(nextJob.revision, 2);
  assert.equal(nextJob.pin, superseded.pin);
  await gwa
    .getByRole("link", { name: "Pending orders for this certificate" })
    .click();
  await gwa.getByText("Clear certificate").waitFor();
  // The desk renders its filters before the page of orders arrives.
  await gwa.locator('#main[aria-busy="false"] tbody tr').first().waitFor();
  assert.equal(await gwa.locator("tbody tr").count(), 50);
  const other = await api(
    process.env.GWA_UI,
    "v1/orders?state=pending&recipient=0e5453540000000002&pin=" + last.pin,
  );
  assert(other.ok());
  assert.deepEqual((await other.json()).orders, []);
  // Every desk view, in both colour schemes: no serious or critical axe finding.
  const views = [
    "#orders",
    "#orders?state=pending",
    "#order/" + last.id,
    "#order/" + superseded.successor,
    "#order/" + last.id + "/dispatches/1",
    "#new",
    "#routes",
    "#gateway/" + recipient,
  ];
  for (const scheme of ["light", "dark"]) {
    await gwa.emulateMedia({ colorScheme: scheme });
    for (const view of views) {
      await gwa.evaluate((h) => {
        location.hash = h;
      }, view);
      await gwa.locator('#main[aria-busy="false"] h1').waitFor();
      const { violations } = await new AxeBuilder({ page: gwa }).analyze();
      const serious = violations.filter((v) => ["serious", "critical"].includes(v.impact));
      assert.deepEqual(
        serious.map((v) => `${scheme} ${view}: ${v.id} ${v.nodes.map((n) => n.target).join(" ")}`),
        [],
      );
    }
  }
  await gwa.emulateMedia({ colorScheme: "light" });
  await gwa.evaluate(() => {
    location.hash = "#orders?state=pending";
  });
  await gwa.locator('#main[aria-busy="false"] tbody tr').first().waitFor();
  await gwa.getByRole("button", { name: "Sign out" }).click();
  await gwa.getByRole("heading", { name: "Employee sign-in" }).waitFor();
  const viewer = admin(
    process.env.IMSYS_GWAD,
    ["grant", "test-viewer", "viewer", recipient],
    { encoding: "utf8" },
  ).trim();
  await gwa.getByLabel("Employee credential").fill(viewer);
  await gwa.getByRole("button", { name: "Sign in", exact: true }).click();
  await gwa.getByText("test-viewer · Viewer").waitFor();
  await gwa.getByRole("heading", { name: "Orders" }).waitFor();
  assert.equal(await gwa.getByRole("link", { name: "New order" }).count(), 0);
  await gwa.locator("tbody tr").first().getByRole("link").click();
  await gwa.getByText("Requested by").waitFor();
  assert.equal(
    await gwa.getByRole("button", { name: "Dispatch order" }).count(),
    0,
  );
  apply([{ op: "retire", recipient }], "desk-retire", "Returned from workshop");
  await gwa.locator("nav").getByText("Gateway directory").click();
  await gwa.getByLabel("Inventory status").selectOption("retired");
  await gwa.getByRole("button", { name: "Search", exact: true }).click();
  await gwa.getByRole("link", { name: "East workshop" }).click();
  await gwa.getByText("Returned from workshop", { exact: false }).waitFor();
  assert.equal(
    await gwa.getByRole("link", { name: "New order", exact: true }).count(),
    0,
  );
  await gwa.goto(
    new URL(process.env.GWA_UI).origin + "/#gateway/0e5453540000000002",
  );
  await gwa.getByRole("heading", { name: "View unavailable" }).waitFor();
  assert.equal(
    await gwa.getByRole("alert").innerText(),
    "No such order or gateway in your assignments.",
  );
  await gwa.getByRole("link", { name: "Restart gateway search" }).click();
  await gwa.getByRole("heading", { name: "Gateway directory" }).waitFor();
  admin(process.env.IMSYS_GWAD, ["revoke", "test-viewer"]);
  await gwa.getByRole("button", { name: /Refresh/ }).click();
  await gwa.getByRole("heading", { name: "Employee sign-in" }).waitFor();
  assert.equal(await gwa.getByText("Requested by").count(), 0);
  const beforeAdvance = await latest();
  const recent = await api(process.env.MME_UI, "meter/advance", {
    expected: beforeAdvance.utc,
    count: 96,
    delta: 1,
  });
  assert(recent.ok());
  const beforeClear = await latest();
  await meter.evaluate(() => {
    location.hash = "display?period=day&age=1";
  });
  await meter.locator(".instrument .metric").waitFor();
  await meter.getByText("Review display reset").click();
  await meter.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(
    (
      await api(process.env.MME_UI, "meter/display/clear", {
        expected: beforeClear.utc,
        confirm: false,
      })
    ).status(),
    400,
  );
  assert.equal(
    (
      await api(process.env.MME_UI, "meter/display/clear", {
        expected: beforeAdvance.utc,
        confirm: true,
      })
    ).status(),
    409,
  );
  await meter.getByText("Review display reset").click();
  await meter
    .getByRole("button", { name: "Clear display history", exact: true })
    .click();
  await meter.getByRole("heading", { name: "History unavailable" }).waitFor();
  assert.deepEqual(await latest(), beforeClear);
  assert.deepEqual(errors, []);
  console.log(
    "Three browser roles passed: register advance, stale edit, history, lost dispatch acknowledgment, grant revocation, receipt replay, keyboard retry, filtered return, directory, submitted window, exact readings, mobile width, keyboard navigation and an axe scan of every desk view in both colour schemes.",
  );
  await ctx.close();
}

(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_PATH || undefined,
  });
  try {
    await verify(browser);
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
