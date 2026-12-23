// The only place the desk turns an instant into text: Europe/Berlin with its zone named, in the
// language on screen. The desk never holds a meter value: the gateway delivers those to its EMT
// (TR-03109-1 §2.2.3).
import { lang, t } from "./words";

/** An API instant, or Unix seconds. */
export type Instant = string | number;

const date = (at: Instant) => new Date(typeof at === "number" ? at * 1000 : at);
const DAY = { day: "2-digit", month: "2-digit", year: "numeric" } as const;
const MINUTE = { hour: "2-digit", minute: "2-digit", timeZoneName: "short" } as const;
const SECOND = { ...MINUTE, second: "2-digit" } as const;

function show(at: Instant, options: Intl.DateTimeFormatOptions, timeZone = "Europe/Berlin") {
  const month = lang === "de" || !options.month ? {} : ({ month: "short" } as const);
  return new Intl.DateTimeFormat(lang === "de" ? "de-DE" : "en-GB", {
    ...options,
    ...month,
    timeZone,
  }).format(date(at));
}

/** `16.12.2026, 09:30:00 MEZ`. */
export const instant = (at: Instant) => show(at, { ...DAY, ...SECOND });
/** The start of a quarter-hour: `16.12.2026, 09:30 MEZ`. */
export const slot = (at: Instant) => show(at, { ...DAY, ...MINUTE });
/** A time of day: `09:30:00 MEZ`. */
export const clock = (at: Instant) => show(at, SECOND);
/** The UTC day an on-demand reading is filed under. */
export const utcDay = (at: Instant) => show(at, DAY, "UTC");
export const machine = (at: Instant) => date(at).toISOString();

/** `4.200 W`, with a no-break space. */
export const watts = (power: number) =>
  `${power.toLocaleString(lang === "de" ? "de-DE" : "en-GB")}\u00a0W`;

/** Unix seconds as the value of a `datetime-local` input, in UTC. */
export function utcInput(seconds: number): string {
  return new Date(seconds * 1000).toISOString().slice(0, 16);
}

/** A `datetime-local` value read as UTC, in Unix seconds, or null. */
export function fromUtcInput(value: string): number | null {
  const millis = Date.parse(`${value}Z`);
  return Number.isSafeInteger(millis) ? millis / 1000 : null;
}

/** How long before its end a certificate needs attention: an eighth of a gateway's two years. */
export const EXPIRY_DAYS = 90;

/** Whole days until a certificate ends (negative once it has), when that needs attention. */
export function expiresSoon(end: string, now = Date.now()): number | null {
  const days = Math.floor((Date.parse(end) - now) / 86_400_000);
  return days < EXPIRY_DAYS ? days : null;
}

/** How far a gateway's clock was from the desk's when it answered. */
export function drift(gateway: string, desk: string): string {
  const seconds = Math.round((Date.parse(gateway) - Date.parse(desk)) / 1000);
  // Both instants are whole seconds and the exchange takes time.
  if (Math.abs(seconds) <= 2) return t.state.inStep;
  const size = Math.abs(seconds);
  const [count, unit] =
    size < 120 ? [size, "s"] : size < 7200 ? [size / 60, "min"] : [size / 3600, "h"];
  // A narrow no-break space keeps the unit beside its value.
  const text = `${Math.round(count)}\u202f${unit}`;
  return seconds < 0 ? t.state.behind(text) : t.state.ahead(text);
}
