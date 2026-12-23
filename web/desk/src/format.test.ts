import { afterEach, describe, expect, it } from "vitest";
import { drift, expiresSoon, fromUtcInput, instant, slot, utcDay, utcInput } from "./format";
import { speak } from "./words";

afterEach(() => speak("en"));

describe("an instant", () => {
  it("is shown in Europe/Berlin with its zone, whatever the machine's zone", () => {
    speak("de");
    expect(instant("2026-12-16T08:30:00Z")).toBe("16.12.2026, 09:30:00 MEZ");
    expect(slot(Date.parse("2026-07-01T10:15:00Z") / 1000)).toBe("01.07.2026, 12:15 MESZ");
    speak("en");
    expect(instant("2026-12-16T08:30:00Z")).toBe("16 Dec 2026, 09:30:00 CET");
  });

  it("tells the two hours of the autumn change apart", () => {
    speak("de");
    expect(slot("2026-10-25T00:30:00Z")).toBe("25.10.2026, 02:30 MESZ");
    expect(slot("2026-10-25T01:30:00Z")).toBe("25.10.2026, 02:30 MEZ");
  });

  it("keeps the order form and the reading day in UTC", () => {
    speak("de");
    expect(utcDay(Date.parse("2026-12-16T23:30:00Z") / 1000)).toBe("16.12.2026");
    expect(utcInput(1800)).toBe("1970-01-01T00:30");
    expect(fromUtcInput("1970-01-01T00:30")).toBe(1800);
    expect(fromUtcInput("")).toBeNull();
  });

  it("names a clock's drift", () => {
    speak("de");
    expect(drift("2026-12-16T08:00:00Z", "2026-12-16T08:30:00Z")).toBe(
      "30\u202fmin hinter dem Desk",
    );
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
