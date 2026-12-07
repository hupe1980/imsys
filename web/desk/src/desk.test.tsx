import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { desk, dispatcher, serve } from "./test-support";

const credentialMode = { body: { sign_in: "credential" } };
const page = (orders: unknown[]) => ({ body: { orders, next: null, previous: null } });
const hostile = '<img src=x onerror="window.pwned=1">';

beforeEach(() => sessionStorage.setItem("imsys-access", "secret"));
afterEach(() => vi.unstubAllGlobals());

describe("the desk", () => {
  it("renders API text as text (SR-002)", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways": {
        body: {
          gateways: [{ recipient: "0e5453540000000001", name: hostile, revision: 1, active: true }],
          next: null,
        },
      },
    });
    desk("#routes");
    expect(await screen.findByRole("link", { name: hostile })).toBeTruthy();
    expect(document.querySelector("img")).toBeNull();
    expect((window as unknown as { pwned?: number }).pwned).toBeUndefined();
  });

  it("offers a viewer no write control (SR-008)", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: { ...dispatcher, writable: false } },
      "GET /api/v1/orders": page([
        {
          id: "7",
          state: "pending",
          kind: "historic",
          recipient: "0e5453540000000001",
          window_start: 0,
          revision: 1,
          changed: false,
          name: "Demo",
          receipt: null,
        },
      ]),
    });
    desk("#orders");
    await screen.findByRole("link", { name: "#7" });
    expect(screen.getByText("ada · Viewer")).toBeTruthy();
    expect(screen.queryByRole("link", { name: /New order/ })).toBeNull();
  });

  it("forgets the credential and drafts when the session ends (SR-004)", async () => {
    sessionStorage.setItem("imsys-draft:0e5453540000000001:1:historic:0", "ref");
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { status: 401, body: { detail: "Sign in." } },
    });
    desk("#orders");
    await screen.findByRole("heading", { name: "Employee sign-in" });
    await waitFor(() => expect(sessionStorage.length).toBe(0));
  });

  it("explains a lookup it cannot use", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/orders": page([]),
    });
    desk("#orders");
    await screen.findByText("No orders match this view.");
    await userEvent.type(screen.getByLabelText("Recipient or #order ID"), "not-a-gateway");
    await userEvent.click(screen.getByRole("button", { name: "Find orders" }));
    expect((await screen.findByRole("alert")).textContent).toBe(
      "Enter an 18-digit gateway recipient or an order ID beginning with #.",
    );
  });

  it("places an order with its reference in the body and Idempotency-Key", async () => {
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways?status=active": {
        body: {
          gateways: [{ recipient: "0e5453540000000001", name: "Demo", revision: 3, active: true }],
          next: null,
        },
      },
      "POST /api/v1/orders": { status: 201, body: { id: "9" } },
      "GET /api/v1/orders/9": { status: 404, body: { detail: "gone" } },
    });
    desk("#new");
    await userEvent.click(await screen.findByRole("button", { name: "Place order" }));
    await waitFor(() => expect(window.location.hash).toBe("#order/9"));
    const post = calls.find((c) => c.method === "POST");
    const body = (await post?.clone().json()) as {
      client_reference: string;
      revision: number;
      kind: string;
      window_start: number;
    };
    expect([body.revision, body.kind, body.window_start]).toEqual([3, "historic", 0]);
    expect(post?.headers.get("Idempotency-Key")).toBe(JSON.stringify(body.client_reference));
    expect(post?.headers.get("Authorization")).toBe("Bearer secret");
  });

  it("orders an on-demand delivery for the current quarter-hour", async () => {
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways?status=active": {
        body: {
          gateways: [{ recipient: "0e5453540000000001", name: "Demo", revision: 3, active: true }],
          next: null,
        },
      },
      "POST /api/v1/orders": { status: 201, body: { id: "10" } },
      "GET /api/v1/orders/10": { status: 404, body: { detail: "gone" } },
    });
    desk("#new");
    await userEvent.click(await screen.findByRole("radio", { name: /On-demand delivery/ }));
    expect(screen.queryByLabelText("First quarter-hour (UTC)")).toBeNull();
    const before = Math.floor(Date.now() / 900_000) * 900;
    await userEvent.click(screen.getByRole("button", { name: "Place order" }));
    await waitFor(() => expect(window.location.hash).toBe("#order/10"));
    const post = calls.find((c) => c.method === "POST");
    const body = (await post?.clone().json()) as { kind: string; window_start: number };
    expect(body.kind).toBe("on_demand");
    expect(body.window_start % 900).toBe(0);
    expect(body.window_start).toBeGreaterThanOrEqual(before);
  });

  it("shows why a gateway refused, and never a meter value", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/orders/4": {
        body: {
          id: "4",
          state: "failed",
          kind: "historic",
          failure: "meter_unavailable",
          refusal: "TST.1.0",
          recipient: "0e5453540000000001",
          pin: "a".repeat(64),
          window_start: 900,
          revision: 1,
          created_by: "ada",
          created_by_id: "ada",
          erased: false,
          can_dispatch: false,
          callback_available: true,
          receipts: [],
          gateway_name: "Demo",
          current_revision: 1,
          active: true,
          attempts: [],
        },
      },
    });
    desk("#order/4");
    expect(await screen.findByRole("heading", { name: "Meter unavailable" })).toBeTruthy();
    expect(screen.getByText("TST.1.0")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Place a new order" }).getAttribute("href")).toBe(
      "#new?recipient=0e5453540000000001&kind=historic&first=900",
    );
    expect(document.body.textContent).not.toMatch(/Wh|Import|Meter records/);
  });
});
