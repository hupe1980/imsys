// The only place the desk turns an instant into text. The desk never holds a
// meter value: the gateway delivers those to its EMT (TR-03109-1 §2.2.3).

/** Unix seconds as `YYYY-MM-DD HH:MM:SS UTC`. */
export function utc(seconds: number): string {
  return `${new Date(seconds * 1000).toISOString().slice(0, 19).replace("T", " ")} UTC`;
}

/** Unix seconds as the value of a `datetime-local` input, in UTC. */
export function utcInput(seconds: number): string {
  return new Date(seconds * 1000).toISOString().slice(0, 16);
}

/** A `datetime-local` value read as UTC, in Unix seconds, or null. */
export function fromUtcInput(value: string): number | null {
  const millis = Date.parse(`${value}Z`);
  return Number.isSafeInteger(millis) ? millis / 1000 : null;
}

/** An API instant as `YYYY-MM-DD HH:MM:SS UTC`. */
export function instant(value: string): string {
  return utc(Date.parse(value) / 1000);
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
  if (Math.abs(seconds) <= 2) return "In step with the desk";
  const size = Math.abs(seconds);
  const text =
    size < 120
      ? `${size} s`
      : size < 7200
        ? `${Math.round(size / 60)} min`
        : `${Math.round(size / 3600)} h`;
  return `${text} ${seconds < 0 ? "behind" : "ahead of"} the desk`;
}
