import { describe, expect, it } from "vitest";
import { fromUtcInput, utc, utcInput } from "./format";

describe("utc", () => {
  it("formats in UTC whatever the machine's zone", () => {
    expect(utc(900)).toBe("1970-01-01 00:15:00 UTC");
    expect(utcInput(1800)).toBe("1970-01-01T00:30");
    expect(fromUtcInput("1970-01-01T00:30")).toBe(1800);
    expect(fromUtcInput("")).toBeNull();
  });
});
