import { describe, expect, it } from "vitest";
import { expiresSoon, fromUtcInput, utc, utcInput } from "./format";

describe("utc", () => {
  it("formats in UTC whatever the machine's zone", () => {
    expect(utc(900)).toBe("1970-01-01 00:15:00 UTC");
    expect(utcInput(1800)).toBe("1970-01-01T00:30");
    expect(fromUtcInput("1970-01-01T00:30")).toBe(1800);
    expect(fromUtcInput("")).toBeNull();
  });
});

describe("expiresSoon", () => {
  it("speaks up 90 days before the end and stays loud after it", () => {
    const now = Date.parse("2026-12-11T12:00:00Z");
    expect(expiresSoon("2027-03-12T12:00:00Z", now)).toBeNull();
    expect(expiresSoon("2027-03-11T11:59:59Z", now)).toBe(89);
    expect(expiresSoon("2026-12-11T13:00:00Z", now)).toBe(0);
    expect(expiresSoon("2026-12-11T11:00:00Z", now)).toBe(-1);
  });
});
