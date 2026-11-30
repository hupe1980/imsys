// The only place the desk turns an instant or a reading into text. Readings
// stay integers (coefficient × 10^scale) and never become a JavaScript number.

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

/** The exact decimal of coefficient × 10^scale. */
export function energy(coefficient: string, scale: number): string {
  const raw = BigInt(coefficient);
  if (Math.abs(scale) > 20) return `${raw} × 10^${scale}`;
  if (scale >= 0) return (raw * 10n ** BigInt(scale)).toString().replace("-", "−");
  const digits = (raw < 0n ? -raw : raw).toString().padStart(1 - scale, "0");
  const cut = digits.length + scale;
  return `${raw < 0n ? "−" : ""}${digits.slice(0, cut)}.${digits.slice(cut)}`;
}
