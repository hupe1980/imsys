const role = document.documentElement.dataset.role;
// The service's page (/page.js) names its workspace and navigation.
let shell = { workspace: "", nav: [["", "", ""]] };
export const $ = (selector) => document.querySelector(selector);
export const esc = (value) =>
  String(value ?? "").replace(
    /[&<>"']/g,
    (c) =>
      ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[
        c
      ],
  );
export const utc = (s) =>
  new Date(Number(s) * 1000)
    .toISOString()
    .replace("T", " ")
    .replace(".000Z", " UTC");
export const wh = (dwh) =>
  (dwh / 10).toLocaleString("en-US", {
    minimumFractionDigits: 1,
    maximumFractionDigits: 1,
  });
export function energy(coefficient, scale) {
  const raw = BigInt(coefficient);
  if (Math.abs(scale) > 20) return raw + " × 10^" + scale;
  if (scale >= 0) return String(raw * 10n ** BigInt(scale));
  const digits = (raw < 0n ? -raw : raw).toString().padStart(1 - scale, "0");
  return (
    (raw < 0n ? "−" : "") + digits.slice(0, scale) + "." + digits.slice(scale)
  );
}
/** An icon of the sprite in index.html; decorative, so it always stands beside its word. */
export const icon = (name) =>
  `<svg class="icon" aria-hidden="true"><use href="#${name}"/></svg>`;
const statusIcon = { critical: "warn", done: "check", info: "info" };
/** A state as its word, its icon and its tint. */
export const status = (tone, word) =>
  `<span class="status ${tone}">${icon(statusIcon[tone])}${esc(word)}</span>`;
export const title = (name, detail = "") =>
  `<div class="title"><h1>${esc(name)}</h1>${detail ? `<p class="sub">${esc(detail)}</p>` : ""}</div>`;
export function table(headers, rows, empty) {
  return rows.length
    ? `<div class="table-wrap"><table><thead><tr>${headers.map((h) => `<th scope="col">${esc(h)}</th>`).join("")}</tr></thead><tbody>${rows.map((c) => `<tr>${c.map((v) => `<td>${v}</td>`).join("")}</tr>`).join("")}</tbody></table></div>`
    : `<p class="empty">${esc(empty)}</p>`;
}
export const facts = (pairs) =>
  `<dl class="facts">${pairs.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${v}</dd>`).join("")}</dl>`;
let renderPage,
  generation = 0,
  toast;
export function notice(text) {
  clearTimeout(toast);
  $("#notice").textContent = text;
  toast = setTimeout(() => ($("#notice").textContent = ""), 4500);
}
export function warn(error) {
  $("#alert").hidden = false;
  $("#alert").innerHTML =
    icon("warn") + `<span>${esc(error.message || String(error))}</span>`;
}
export function clearError() {
  $("#alert").hidden = true;
  $("#alert").textContent = "";
}
export async function api(path, body) {
  const headers = {
    Authorization: "Bearer " + (sessionStorage.getItem("imsys-access") || ""),
  };
  const opts = { headers, cache: "no-store" };
  if (body !== undefined) {
    opts.method = "POST";
    headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const response = await fetch("/api/" + path, opts);
  if (!response.ok) {
    // Problem details (RFC 9457) carry the sentence for people in `detail`.
    const text = await response.text();
    let detail = text;
    if (response.headers.get("Content-Type")?.startsWith("application/problem+json"))
      try {
        detail = JSON.parse(text).detail ?? text;
      } catch {}
    const error = Error(
      String(detail).slice(0, 600) || `Request failed (${response.status})`,
    );
    error.status = response.status;
    throw error;
  }
  return response.json();
}
export async function perform(button, action) {
  if (button.disabled) return;
  const label = button.innerHTML;
  const hash = location.hash;
  button.disabled = true;
  button.textContent = "Working…";
  clearError();
  try {
    await action();
  } catch (e) {
    if (button.isConnected) warn(e);
  } finally {
    // The hash changes before hashchange renders the destination. Disable stale links immediately.
    if (button.isConnected && location.hash !== hash) {
      $("#view").inert = true;
      $("#view").setAttribute("aria-busy", "true");
    }
    button.disabled = false;
    button.innerHTML = label;
  }
}
export function onForm(selector, fn) {
  $(selector).onsubmit = (e) => {
    e.preventDefault();
    const f = e.currentTarget;
    perform(f.querySelector("button[type=submit]"), () => fn(new FormData(f)));
  };
}
export function locationParts() {
  const [page, query = ""] = location.hash.slice(1).split("?");
  return {
    page: page || shell.nav[0][0],
    query: new URLSearchParams(query),
  };
}
export async function refresh(focus = false) {
  const run = ++generation;
  const { page, query } = locationParts();
  clearError();
  $("#view").inert = true;
  $("#view").setAttribute("aria-busy", "true");
  for (const a of document.querySelectorAll("nav a")) {
    if (a.hash === "#" + page) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  try {
    const screen = await renderPage(page, query);
    if (run !== generation) return;
    $("#view").innerHTML = screen.html;
    screen.bind?.();
    const now = new Date();
    $("#updated").dateTime = now.toISOString();
    $("#updated").textContent =
      "Updated " + now.toISOString().slice(11, 19) + " UTC";
    document.title =
      ($("#view h1")?.textContent || shell.workspace) + " · imsys";
    if (focus) {
      $("#main").focus({ preventScroll: true });
      window.scrollTo(0, 0);
    }
  } catch (e) {
    if (run === generation) {
      $("#view").innerHTML =
        '<h1>View unavailable</h1><p class="sub">Check the service connection and refresh.</p>';
      document.title = "View unavailable · imsys";
      if (focus) $("#main").focus({ preventScroll: true });
      $("#updated").textContent = "";
      warn(e);
    }
  } finally {
    if (run === generation) {
      $("#view").setAttribute("aria-busy", "false");
      $("#view").inert = false;
    }
  }
}
function acceptAccessLink() {
  const key = new URLSearchParams(location.hash.slice(1)).get("access");
  if (!key) return;
  sessionStorage.setItem("imsys-access", key);
  history.replaceState(null, "", location.pathname);
}
async function boot() {
  const module = await import("/page.js");
  shell = { workspace: module.workspace, nav: module.nav };
  const [name, links] = [shell.workspace, shell.nav];
  $("#workspace").textContent = name;
  $("#crumb").textContent = name;
  $("#nav").innerHTML = links
    .map(
      ([path, sign, text]) =>
        `<a href="#${path}">${icon(sign)}${text}</a>`,
    )
    .join("");
  acceptAccessLink();
  renderPage = module.render;
  $("#refresh").onclick = () => refresh();
  $(".skip").onclick = (e) => {
    e.preventDefault();
    $("#main").focus();
  };
  $("#nav").addEventListener("click", (event) => {
    const anchor = event.target.closest("a");
    if (
      anchor &&
      anchor.hash === location.hash &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      event.preventDefault();
      refresh(true);
    }
  });
  window.addEventListener("hashchange", () => {
    acceptAccessLink();
    refresh(true);
  });
  await refresh();
}
boot().catch(warn);
setInterval(() => {
  if (
    ((role === "gateway" && locationParts().page === "events") ||
      role === "emt") &&
    !document.hidden &&
    $("#view").getAttribute("aria-busy") === "false"
  )
    refresh();
}, 5000);
