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
