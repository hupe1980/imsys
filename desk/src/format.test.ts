import { describe, expect, it } from "vitest";
import { energy, fromUtcInput, utc, utcInput } from "./format";

describe("energy", () => {
  it("keeps every digit of the exact decimal", () => {
    expect(energy("12355", -1)).toBe("1235.5");
    expect(energy("9007199254740993", -3)).toBe("9007199254740.993");
    expect(energy("-5", 2)).toBe("−500");
    expect(energy("-5", -3)).toBe("−0.005");
    expect(energy("0", -1)).toBe("0.0");
    expect(energy("7", 40)).toBe("7 × 10^40");
  });
});

describe("utc", () => {
  it("formats in UTC whatever the machine's zone", () => {
    expect(utc(900)).toBe("1970-01-01 00:15:00 UTC");
    expect(utcInput(1800)).toBe("1970-01-01T00:30");
    expect(fromUtcInput("1970-01-01T00:30")).toBe(1800);
    expect(fromUtcInput("")).toBeNull();
  });
});
