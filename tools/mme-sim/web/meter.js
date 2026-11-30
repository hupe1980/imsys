import {
  $,
  api,
  esc,
  facts,
  notice,
  onForm,
  refresh,
  table,
  title,
  utc,
  wh,
} from "./app.js";

const depths = { day: 730, week: 104, month: 24, year: 2 };

function chart(samples) {
  const canvas = $("#trend");
  const width = canvas.clientWidth,
    height = canvas.clientHeight,
    ratio = devicePixelRatio;
  canvas.width = width * ratio;
  canvas.height = height * ratio;
  const ctx = canvas.getContext("2d");
  ctx.scale(ratio, ratio);
  const first = samples[0],
    last = samples.at(-1);
  const x = (p) =>
    4 + ((width - 8) * (p.utc - first.utc)) / Math.max(1, last.utc - first.utc);
  const y = (p) =>
    height -
    5 -
    ((height - 10) * (p.dwh - first.dwh)) / Math.max(1, last.dwh - first.dwh);
  ctx.strokeStyle = "#43675f";
  for (const fraction of [0.1, 0.5, 0.9]) {
    ctx.beginPath();
    ctx.moveTo(0, height * fraction);
    ctx.lineTo(width, height * fraction);
    ctx.stroke();
  }
  ctx.strokeStyle = "#c6ef96";
  ctx.lineWidth = 2.5;
  ctx.beginPath();
  samples.forEach((p, i) =>
    i ? ctx.lineTo(x(p), y(p)) : ctx.moveTo(x(p), y(p)),
  );
  ctx.stroke();
  ctx.fillStyle = "#dcffb8";
  ctx.beginPath();
  ctx.arc(x(last), y(last), 3.5, 0, 2 * Math.PI);
  ctx.fill();
}

async function display(q) {
  const period = q.get("period") || "day",
    age = q.get("age") || "1";
  const {
    reading,
    origin,
    utc: reviewed,
    writable,
  } = await api("meter/display?" + new URLSearchParams({ period, age }));
  return {
    html:
      title(
        "mME / History",
        "Consumer display",
        "Inspect energy imported during a completed display period.",
      ) +
      `<section class="panel"><form class="fields" id="display"><label><span id="period-label">Period</span><select aria-labelledby="period-label" name="period">${Object.keys(
        depths,
      )
        .map((s) => `<option ${s === period ? "selected" : ""}>${s}</option>`)
        .join("")}</select></label>
    <label>Periods ago<input type="number" min="1" max="${depths[period]}" name="age" value="${esc(age)}" required></label><button type="submit">Show consumption</button></form></section>
    <section class="instrument"><div class="label">${esc(age)} ${esc(period)} period(s) ago · import</div>${
      reading
        ? `<div class="metric">${wh(reading.dwh)} <small>Wh</small></div><time>${utc(reading.start)} — ${utc(reading.end)}</time>`
        : `<h2 class="display-empty">History unavailable</h2><p class="hint">This meter has no complete reading for the selected period.</p>`
    }</section>
    <section class="panel"><div class="panel-head"><h2>Display history</h2></div><p class="hint">Periods start at ${utc(origin)}.</p>
    ${writable ? `<details id="clear-history"><summary>Review display reset</summary><p class="control-note">Clear all day, week, month and year values at ${utc(reviewed)}. Each period starts collecting again from this time. The lifetime register and gateway readings stay available.</p><form class="actions" id="confirm-clear"><button type="submit">Clear display history</button><button type="button" id="cancel-clear">Cancel</button></form></details>` : ""}</section>`,
    bind() {
      if (writable) {
        $("#cancel-clear").onclick = () => {
          $("#clear-history").open = false;
          $("#clear-history summary").focus();
        };
        onForm("#confirm-clear", async () => {
          await api("meter/display/clear", {
            expected: reviewed,
            confirm: true,
          });
          await refresh();
          notice("Display history cleared");
        });
      }
      const f = $("#display");
      f.period.onchange = () => {
        f.age.max = depths[f.period.value];
        f.age.value = 1;
      };
      onForm("#display", (data) => {
        location.hash = "display?" + new URLSearchParams(data);
      });
    },
  };
}

export const workspace = "Meter simulator";
export const nav = [
  ["register", "∿", "Meter register"],
  ["display", "▦", "Consumer display"],
];

export async function render(page, q) {
  if (page === "display") return display(q);
  if (page !== "register") throw Error("Unknown meter view");
  const m = await api("meter"),
    samples = m.readings,
    last = samples.at(-1);
  return {
    html:
      title(
        "mME / Simulator",
        "Meter register",
        "Imported active energy · OBIS 1-0:1.8.0",
      ) +
      `<section class="instrument"><div class="split"><div><div class="label">Cumulative import</div><div class="metric">${wh(last.dwh)} <small>Wh</small></div></div><time>${utc(last.utc)}</time></div>
    <canvas id="trend" class="canvas" aria-label="Cumulative import over the readings listed below" role="img"></canvas>
    <div class="split hint"><span>${utc(samples[0].utc)}</span><span>${samples.length} retained reading${samples.length === 1 ? "" : "s"}</span></div></section>
    <div class="grid"><section class="panel"><div class="panel-head"><h2>Advance the meter</h2></div>${
      m.writable
        ? `<form id="advance" class="form"><div class="fields"><label>Wh per interval<input name="delta" type="number" min="0" max="429496729.5" step=".1" value="15" required></label>
    <label>15-minute intervals<input type="number" min="1" max="70080" name="count" value="1" required></label></div>
    <output class="hint" id="preview"></output><button class="primary" type="submit">Advance meter</button></form>`
        : "<p>This fixed fixture is read-only.</p>"
    }</section>
    <section class="panel"><div class="panel-head"><h2>Meter connection</h2></div>${facts(
      [
        ["Protocol", esc(m.protocol)],
        ["Endpoint", esc(m.address)],
        ["Storage", m.persistent ? "SQLite" : "Memory"],
        ["Clock", "Simulated UTC"],
      ],
    )}</section></div>
    <section class="panel"><div class="panel-head"><h2>Register history</h2><a href="#display">Consumer display →</a></div>${table(["Meter time (UTC)", "Import (Wh)", "Change (Wh)"], samples.map((s, i) => [utc(s.utc), wh(s.dwh), i ? wh(s.dwh - samples[i - 1].dwh) : "—"]).reverse(), "No readings")}</section>`,
    bind() {
      chart(samples);
      if (!m.writable) return;
      const f = $("#advance");
      f.oninput = () => {
        $("#preview").textContent = f.checkValidity()
          ? `Result: ${wh(last.dwh + Math.round(Number(f.delta.value) * 10) * Number(f.count.value))} Wh at ${utc(last.utc + 900 * Number(f.count.value))}`
          : "";
      };
      f.oninput();
      onForm("#advance", async (data) => {
        const r = await api("meter/advance", {
          expected: last.utc,
          delta: Math.round(Number(data.get("delta")) * 10),
          count: Number(data.get("count")),
        });
        await refresh();
        notice(`Meter advanced to ${wh(r.dwh)} Wh`);
      });
    },
  };
}
