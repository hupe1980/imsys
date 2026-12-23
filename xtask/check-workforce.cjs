// Run through xtask/check-workforce.py with its disposable TLS proxy, Dex and PostgreSQL.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const https = require("node:https");
const path = require("node:path");
const { chromium } = require("playwright");

const env = process.env;
const desk = env.WORKFORCE_DESK;
const users = JSON.parse(env.WORKFORCE_USERS);
const north = "0e5453540000000001";
const south = "0e5453540000000002";
const ca = readFileSync(path.join(env.WORKFORCE_LAB_DIR, "ca.pem"));
let checkpoint = "Browser startup";
const flow = [];
function trace(response) {
  const url = new URL(response.url());
  const route =
    url.origin === desk &&
    ["/auth/login", "/auth/callback", "/api/v1/session", "/"].includes(
      url.pathname,
    )
      ? url.pathname
      : url.origin === new URL(env.WORKFORCE_ISSUER).origin &&
          response.request().isNavigationRequest()
        ? "provider page"
        : "";
  if (route) {
    flow.push(route + " " + response.status());
    if (flow.length > 16) flow.shift();
  }
}

function request(method, route, cookie, headers = {}, json) {
  const body = json === undefined ? undefined : JSON.stringify(json);
  return new Promise((resolve, reject) => {
    const req = https.request(
      new URL(route, desk),
      {
        ca,
        method,
        headers: {
          ...(cookie && { Cookie: cookie }),
          ...(body && {
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(body),
          }),
          ...headers,
        },
      },
      (res) => {
        let text = "";
        res.setEncoding("utf8").on("data", (chunk) => {
          text += chunk;
        });
        res.on("end", () =>
          resolve({ status: res.statusCode, headers: res.headers, text }),
        );
      },
    );
    req.on("error", reject);
    req.end(body);
  });
}

async function keyboard(page, target) {
  await target.waitFor();
  for (let i = 0; i < 112; i++) {
    if (await target.evaluate((el) => el === document.activeElement)) {
      await page.keyboard.press("Enter");
      return;
    }
    await page.keyboard.press("Tab");
  }
  throw Error("Action unavailable by keyboard");
}

async function openLogin(browser, role, destination = "#orders") {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  page.on("response", trace);
  page.setDefaultTimeout(12000);
  await page.goto(desk + "/" + destination);
  const start = page.getByRole("button", {
    name: "Sign in with your organization",
  });
  await start.waitFor();
  assert.equal(await page.getByLabel("Employee credential").count(), 0);
  await keyboard(page, start);
  await page.waitForURL(
    (url) => url.origin === new URL(env.WORKFORCE_ISSUER).origin,
  );
  await page.locator("input#login").fill(users[role].email);
  await page.locator("#password").fill(env.WORKFORCE_PASSWORD);
  await page.locator("#submit-login").press("Enter");
  return { ctx, page };
}

async function login(browser, role, destination = "#orders") {
  const { ctx, page } = await openLogin(browser, role, destination);
  const heading = role === "empty" ? "No gateways assigned" : "Orders";
  try {
    await page.getByRole("heading", { name: heading, exact: true }).waitFor();
  } catch (error) {
    const url = new URL(page.url());
    const screen = ["#sign-in-failed", "#access-denied", destination].includes(
      url.hash,
    )
      ? url.hash
      : "other";
    console.error(
      "Sign-in ended on " +
        (url.origin === desk ? "desk " + screen : "provider"),
    );
    throw error;
  }
  assert.equal(new URL(page.url()).hash, destination);
  assert.equal(
    await page.locator("#main").evaluate((el) => el === document.activeElement),
    true,
  );
  const raw = (await ctx.cookies(desk)).find(
    (c) => c.name === "__Host-gwad-session",
  );
  assert(
    raw &&
      raw.httpOnly &&
      raw.secure &&
      raw.sameSite === "Lax" &&
      raw.path === "/",
  );
  assert.equal(raw.domain, new URL(desk).hostname);
  assert(
    raw.expires > Date.now() / 1000 &&
      raw.expires <= Date.now() / 1000 + 8 * 3600 + 1,
  );
  assert(!(await page.evaluate(() => document.cookie)).includes("__Host-gwad"));
  assert.equal(
    await page.evaluate(() => sessionStorage.getItem("imsys-access")),
    null,
  );
  const cookie = raw.name + "=" + raw.value;
  const session = await request("GET", "/api/v1/session", cookie);
  assert.equal(session.status, 200);
  assert.equal(session.headers["cache-control"], "no-store");
  assert.equal(session.headers["referrer-policy"], "no-referrer");
  const principal = JSON.parse(session.text);
  assert.equal(principal.employee_id, users[role].id);
  assert.equal(principal.has_scope, role !== "empty");
  assert.equal(principal.writable, role === "dispatcher");
  return {
    ctx,
    page,
    cookie,
    principal,
    headers: { Origin: desk, "X-CSRF-Token": principal.csrf },
  };
}

function provision(...args) {
  execFileSync(env.IMSYS_GWAD, ["workforce", ...args], {
    stdio: "pipe",
    timeout: 10000,
  });
}
function iam(action) {
  execFileSync(
    "python3",
    [path.join(__dirname, "check-workforce.py"), "--iam", action, "dispatcher"],
    { stdio: "pipe", timeout: 40000 },
  );
}
async function verify(browser) {
  checkpoint = "Organization sign-in and bookmarked orders";
  const operator = await login(browser, "dispatcher", "#orders?state=pending");
  const { page, cookie, headers } = operator;
  const user = users.dispatcher;
  await page.getByText(user.label + " · Dispatcher", { exact: true }).waitFor();
  await page.setViewportSize({ width: 390, height: 840 });
  assert(await page.evaluate(() => document.body.scrollWidth <= innerWidth));
  await keyboard(page, page.getByRole("link", { name: /New order/ }));
  await page.getByRole("heading", { name: "New order", exact: true }).waitFor();
  // The only gateway in the assignment needs no choosing.
  await page.getByText(north).first().waitFor();
  await keyboard(page, page.getByRole("button", { name: "Place order" }));
  await page.getByRole("heading", { name: /^Order #\d+$/ }).waitFor();
  const id = new URL(page.url()).hash.match(/^#order\/(\d+)/)[1];
  const prior = JSON.parse(
    (await request("GET", "/api/v1/orders/" + id, cookie)).text,
  );
  assert.equal(prior.created_by_id, user.id);
  assert.equal(prior.created_by, user.label);
  const newOrder = {
    client_reference: "shift-acceptance",
    recipient: north,
    revision: 1,
    kind: "historic",
    window_start: 0,
  };
  // REF-3: the reference travels in the body and in Idempotency-Key.
  const keyed = (h) => ({ ...h, "Idempotency-Key": '"shift-acceptance"' });

  checkpoint = "Dispatcher write scope, session CSRF and namesake attribution";
  for (const bad of [
    {},
    { Origin: desk },
    { ...headers, Origin: "https://unrelated.example" },
  ]) {
    assert.equal(
      (await request("POST", "/api/v1/orders", cookie, bad, newOrder)).status,
      403,
    );
  }
  assert.equal(
    (
      await request("POST", "/api/v1/orders", cookie, keyed(headers), {
        ...newOrder,
        recipient: south,
      })
    ).status,
    404,
  );
  const other = await login(browser, "dispatcher");
  assert(
    other.cookie !== cookie && other.principal.csrf !== operator.principal.csrf,
  );
  assert.equal(
    (await request("POST", "/api/v1/orders", cookie, other.headers, newOrder)).status,
    403,
  );
  provision("rename", user.id, users.viewer.label);
  const renamed = await request("POST", "/api/v1/orders", cookie, keyed(headers), newOrder);
  assert.equal(renamed.status, 201);
  assert.equal(JSON.parse(renamed.text).created_by, users.viewer.label);
  assert.equal(JSON.parse(renamed.text).created_by_id, user.id);
  let history = JSON.parse(
    (await request("GET", "/api/v1/orders/" + id, cookie)).text,
  );
  assert.equal(history.created_by, user.label);

  checkpoint = "Viewer, empty scope, unbound identity and failed login";
  const viewer = await login(browser, "viewer", "#orders?state=pending");
  const routes = JSON.parse(
    (await request("GET", "/api/v1/gateways", viewer.cookie)).text,
  );
  assert.deepEqual(
    routes.gateways.map((r) => r.recipient),
    [south],
  );
  assert.equal(
    (
      await request("POST", "/api/v1/orders", viewer.cookie, viewer.headers, {
        ...newOrder,
        recipient: south,
      })
    ).status,
    403,
  );
  assert.equal(
    (await request("GET", "/api/v1/orders/" + id, viewer.cookie)).status,
    404,
  );
  assert.equal(
    await viewer.page.getByRole("link", { name: /New order/ }).count(),
    0,
  );
  // A filtered link opens its view after sign-in (042 US5).
  const filtered = "#routes?health=certificate&status=active";
  const linked = await openLogin(browser, "viewer", filtered);
  await linked.page
    .getByRole("heading", { name: "Gateway directory", exact: true })
    .waitFor();
  assert.equal(new URL(linked.page.url()).hash, filtered);
  await linked.page.getByRole("link", { name: "South gateway" }).waitFor();
  assert.equal(
    await linked.page.getByLabel("Needs attention").inputValue(),
    "certificate",
  );
  await linked.ctx.close();
  const empty = await login(browser, "empty");
  assert.equal(
    (await request("GET", "/api/v1/gateways/" + north, empty.cookie)).status,
    404,
  );
  await empty.ctx.close();
  const denied = await openLogin(browser, "denied");
  await denied.page
    .getByRole("heading", { name: "Desk access denied" })
    .waitFor();
  assert.equal(
    (await denied.ctx.cookies(desk)).some(
      (c) => c.name === "__Host-gwad-session",
    ),
    false,
  );
  await keyboard(
    denied.page,
    denied.page.getByRole("link", { name: "Return to sign-in" }),
  );
  await denied.page
    .getByRole("heading", { name: "Employee sign-in" })
    .waitFor();
  await denied.page.goto(desk + "/auth/callback?state=expired&code=expired");
  await denied.page
    .getByRole("heading", { name: "Sign-in unsuccessful" })
    .waitFor();
  await denied.page
    .getByRole("button", { name: "Try sign-in again" })
    .waitFor();
  assert.equal(new URL(denied.page.url()).search, "");
  await denied.ctx.close();

  checkpoint = "Logout, accepted order authorization and offboarding";
  // Closing a desk session must leave its durable dispatch decision intact.
  const dispatch = await request(
    "POST",
    "/api/v1/orders/" + id + "/dispatches",
    other.cookie,
    other.headers,
    { after: 0 },
  );
  assert.equal(dispatch.status, 202);
  await keyboard(
    other.page,
    other.page.getByRole("button", { name: "Sign out" }),
  );
  await other.page.getByRole("heading", { name: "Employee sign-in" }).waitFor();
  assert.equal(
    (await request("GET", "/api/v1/session", other.cookie)).status,
    401,
  );
  history = JSON.parse((await request("GET", "/api/v1/orders/" + id, cookie)).text);
  assert(["queued", "running", "retry_wait"].includes(history.receipt.state));
  assert.equal(history.receipt.employee_id, user.id);
  assert.equal(history.receipt.employee, users.viewer.label);
  const another = await login(browser, "dispatcher");
  const start = performance.now();
  iam("disable");
  for (const previous of [operator, another]) {
    assert.equal(
      (await request("GET", "/api/v1/session", previous.cookie)).status,
      401,
    );
    assert.equal(
      (
        await request(
          "POST",
          "/api/v1/orders",
          previous.cookie,
          previous.headers,
          newOrder,
        )
      ).status,
      401,
    );
    await previous.page.getByRole("button", { name: "Refresh", exact: true }).click();
    await previous.page
      .getByRole("heading", { name: "Employee sign-in" })
      .waitFor();
  }
  const elapsed = Math.round(performance.now() - start);
  iam("disable");
  const disabled = await openLogin(browser, "dispatcher");
  // Dex's local connector denies the removed directory entry before returning to gwad.
  await disabled.page
    .getByText(/invalid (email|username)|invalid.*password/i)
    .first()
    .waitFor();
  assert.equal(
    new URL(disabled.page.url()).origin,
    new URL(env.WORKFORCE_ISSUER).origin,
  );
  await disabled.ctx.close();
  iam("enable");
  provision(
    "grant",
    env.WORKFORCE_ISSUER,
    user.subject,
    user.id,
    user.label,
    "dispatcher",
    north,
  );
  for (const previous of [operator, another]) {
    assert.equal(
      (await request("GET", "/api/v1/session", previous.cookie)).status,
      401,
    );
  }
  const reenabled = await login(browser, "dispatcher");
  const deadline = Date.now() + 30000;
  while (true) {
    const r = JSON.parse(
      (
        await request(
          "GET",
          "/api/v1/orders/" + id + "/dispatches/1",
          reenabled.cookie,
        )
      ).text,
    );
    if (r.state === "stopped") {
      assert.equal(r.reason, "authority_changed");
      assert(r.attempts <= 1);
      break;
    }
    assert(Date.now() < deadline, "Receipt did not observe grant change");
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  assert.equal(
    (await request("GET", "/api/v1/session", viewer.cookie)).status,
    200,
  );
  await keyboard(
    viewer.page,
    viewer.page.getByRole("button", { name: "Sign out" }),
  );
  await viewer.page
    .getByRole("heading", { name: "Employee sign-in" })
    .waitFor();
  assert.equal(
    (await request("GET", "/api/v1/session", viewer.cookie)).status,
    401,
  );
  console.log(
    `Workforce browser passed keyboard sign-in, scoped writes, attribution, logout and regrant. Two sessions denied after the IAM event in ${elapsed} ms.`,
  );
}

(async () => {
  const browser = await chromium.launch({
    executablePath: env.CHROME_PATH || undefined,
    args: ["--ignore-certificate-errors-spki-list=" + env.WORKFORCE_SPKI],
  });
  try {
    await verify(browser);
  } finally {
    await browser.close();
  }
})().catch((error) => {
  // Browser diagnostics may contain a provider URL or cookie. Keep credentials out of CI logs.
  console.error(checkpoint + " failed (" + error.name + ").", flow.join(" → "));
  if (error.stack) {
    const location = error.stack
      .split("\n")
      .find((line) => line.includes(__filename + ":"));
    if (location) console.error(location.trim());
  }
  process.exitCode = 1;
});
