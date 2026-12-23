import {
  $,
  api,
  energy,
  esc,
  facts,
  icon,
  notice,
  perform,
  refresh,
  status,
  table,
  title,
  utc,
} from "./app.js";

export const workspace = "Gateway simulator";
export const nav = [
  ["overview", "flow", "Gateway status"],
  ["events", "doc", "Event journal"],
];

export async function render(page) {
  const g = await api("gateway"),
    c = g.config;
  if (page === "events")
    return {
      html:
        title(
          "Event journal",
          "Latest 32 events · refreshes every five seconds while visible.",
        ) +
        `<section class="panel">${table(
          ["System time (UTC)", "Event"],
          g.events.map((e) => [utc(e.utc), esc(e.message)]),
          "Waiting for the first event",
        )}</section>`,
    };
  if (page !== "overview") throw Error("Unknown gateway view");
  return {
    html:
      title(
        "Gateway status",
        "Commissioned recipient " + c.recipient,
      ) +
      `<section class="panel"><div class="panel-head"><h2>Wake-up reception</h2>${g.paused ? status("critical", "Paused") : status("done", "Listening")}</div>
    <div class="flow"><div class="node"><strong>GWA callback</strong><small>${esc(c.callback)}</small></div><div class="node"><strong>Gateway wake-up</strong><small>${esc(c.udp)}</small></div><div class="node"><strong>LMN meter · ${esc(c.protocol)}</strong><small>${esc(c.meter)}</small></div><div class="node"><strong>EMT · INFO-REPORT</strong><small>${esc(c.emt)}</small></div></div></section>
    <div class="grid"><section class="panel"><div class="panel-head"><h2>Reception control</h2></div><p class="control-note">${g.paused ? "Incoming wake-ups are being discarded." : "Pausing drops incoming wake-ups. An active order can finish."}</p><button id="reception">${g.paused ? "Resume" : "Pause"} reception</button></section>
    <section class="panel"><div class="panel-head"><h2>Clock</h2>${g.clock_valid ? status("done", "Synchronized") : status("critical", "Not synchronized")}</div><p class="control-note">${g.clock_valid ? "Losing synchronization shows up in the GWA desk at the next state read and raises an alarm." : "The gateway reports an invalid time until you restore it."}</p><button id="clock">${g.clock_valid ? "Lose" : "Restore"} synchronization</button></section>
    <section class="panel"><div class="panel-head"><h2>Controlled device</h2>${g.limit ? status("done", "At most " + g.limit.watts + " W") : status("done", "No limit")}</div><p class="control-note">${g.limit ? "Limits " + esc(g.limit.direction) + " until " + utc(g.limit.until) + "." : "A power limit from the GWA goes to this device. The system log records its answer."}</p><div class="actions" role="group" aria-label="Answer to the next limit">${[
      ["confirms", "Confirm limits"],
      ["refuses", "Refuse limits"],
      ["silent", "Stay silent"],
    ]
      .map(
        ([answer, text]) =>
          `<button data-device="${answer}" aria-pressed="${g.device === answer}">${text}</button>`,
      )
      .join("")}</div></section>
    <section class="panel"><div class="panel-head"><h2>Last activity</h2><a href="#events">Event journal ${icon("chevron")}</a></div>${facts(
      [
        ["Phase", esc(g.phase)],
        ["Last event", esc(g.events[0]?.message)],
        ["System time", utc(g.events[0].utc)],
      ],
    )}</section></div>
    <section class="panel"><div class="panel-head"><h2>Last meter response</h2>${g.window !== null ? `<time>${utc(g.window)}</time>` : ""}</div>${table(
      ["Reference time (UTC)", "Import (Wh)"],
      g.records.map((r) => [utc(r.utc), esc(energy(r.coefficient, r.scale))]),
      g.window === null
        ? "Dispatch an order from the GWA to see what the gateway delivers to its EMT."
        : "The meter returned no records for this window.",
    )}</section>`,
    bind() {
      const clock = $("#clock");
      clock.onclick = () =>
        perform(clock, async () => {
          await api("gateway/clock", { valid: !g.clock_valid });
          await refresh();
          notice(g.clock_valid ? "Clock invalid" : "Clock synchronized");
        });
      for (const button of document.querySelectorAll("[data-device]"))
        button.onclick = () =>
          perform(button, async () => {
            await api("gateway/device", { device: button.dataset.device });
            await refresh();
            notice("Device answer set");
          });
      const button = $("#reception");
      button.onclick = () =>
        perform(button, async () => {
          await api("gateway/reception", { paused: !g.paused });
          await refresh();
          notice(g.paused ? "Reception resumed" : "Reception paused");
        });
    },
  };
}
