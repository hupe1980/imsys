import { api, energy, esc, facts, table, title, utc } from "./app.js";

export const workspace = "Metering data system";
export const nav = [
  ["deliveries", "⇣", "Deliveries"],
  ["refused", "⊘", "Refused"],
];

export async function render(page) {
  const e = await api("emt"),
    c = e.config;
  if (page === "refused")
    return {
      html:
        title(
          "EMT / INFO-REPORT",
          "Refused deliveries",
          "A delivery is refused when its peer, signature or encryption does not match commissioning.",
        ) +
        `<section class="panel">${table(
          ["Received (UTC)", "Reason"],
          e.refused.map((r) => [utc(r.utc), esc(r.reason)]),
          "Nothing refused",
        )}</section>`,
    };
  if (page !== "deliveries") throw Error("Unknown EMT view");
  const last = e.deliveries[0];
  return {
    html:
      title(
        "EMT / INFO-REPORT",
        "Deliveries",
        "Signed by gateway " +
          c.gateway +
          ", encrypted for this EMT. The administrator sends orders and never sees a value.",
      ) +
      `<section class="panel"><div class="panel-head"><h2>Receiver</h2></div>${facts([
        ["INFO-REPORT", esc(c.listen)],
        ["Commissioned gateway", esc(c.gateway)],
        ["Deliveries kept", String(e.deliveries.length)],
      ])}</section>` +
      (last
        ? `<section class="panel"><div class="panel-head"><h2>Latest delivery</h2><time>${utc(last.received)}</time></div>${table(
            ["Reference time (UTC)", "Import (Wh)", "Status"],
            last.records.map((r) => [
              utc(r.utc),
              esc(energy(r.coefficient, r.scale)),
              r.status === null ? "—" : esc(String(r.status)),
            ]),
            "The gateway delivered an empty window.",
          )}</section>`
        : "") +
      `<section class="panel"><div class="panel-head"><h2>All deliveries</h2></div>${table(
        ["Received (UTC)", "Gateway", "Window (UTC)", "Records", "Repeats", "Content digest"],
        e.deliveries.map((d) => [
          utc(d.received),
          esc(d.gateway),
          utc(d.window),
          String(d.records.length),
          d.repeats ? `${d.repeats} · last ${utc(d.repeated)}` : "—",
          `<code>${esc(d.digest.slice(0, 16))}…</code>`,
        ]),
        "Dispatch an order from the GWA desk; the gateway delivers here.",
      )}</section>`,
  };
}
