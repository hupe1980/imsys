import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import links from "../links.json";
import { parse } from "./route";
import { desk, dispatcher, serve } from "./test-support";
import { dispatchStates, kinds, states } from "./ui";
import { healthFilters } from "./views/Gateways";

const credentialMode = { body: { sign_in: "credential" } };
const page = (orders: unknown[]) => ({ body: { orders, next: null, previous: null } });
const soon = new Date(Date.now() + 10.5 * 86_400_000).toISOString();
const demo = {
  recipient: "0e5453540000000001",
  name: "Demo",
  revision: 3,
  active: true,
  tr_edition: "2.0",
  certificate_expires: "2099-01-01T00:00:00Z",
};
const hostile = '<img src=x onerror="window.pwned=1">';

beforeEach(() => sessionStorage.setItem("imsys-access", "secret"));
afterEach(() => vi.unstubAllGlobals());

describe("links.json", () => {
  // `gwad` restores every link of this list after organization sign-in.
  it("has a link for every filter the desk offers", () => {
    const offered = {
      health: healthFilters,
      kind: kinds,
      state: states,
      dispatch_state: dispatchStates,
    };
    const linked = links.map((hash) => parse(hash).query);
    for (const [field, values] of Object.entries(offered))
      for (const value of Object.keys(values))
        expect(
          linked.some((query) => query.get(field) === value),
          `${field}=${value}`,
        ).toBe(true);
  });
});

describe("the desk", () => {
  it("renders API text as text (SR-002)", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways": {
        body: {
          gateways: [{ ...demo, name: hostile }],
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
          gateways: [demo],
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
          gateways: [demo],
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

  describe("a gateway's state", () => {
    const recipient = "0e5453540000000001";
    const gateway = {
      name: "Demo",
      recipient,
      revision: 3,
      active: true,
      pin: "a".repeat(64),
      tr_edition: "2.0",
      certificate_expires: "2099-01-01T00:00:00Z",
      history: { revisions: [], next: null },
      installation: null,
    };
    const state = {
      recipient,
      identification: "ETST0000000001",
      last_contact: "2026-12-11T08:00:02Z",
      read_at: "2026-12-11T08:00:00Z",
      order: "5",
      state: {
        manufacturer: "TST",
        firmware: "1.4.2",
        clock: { synchronized: false, current_time: "2026-12-11T07:30:00Z" },
        security_module: { root_certificates: [1], administrator_keys: [2] },
        firmware_update: "idle",
      },
      alarms: [
        {
          id: "7",
          source: "clock",
          code: null,
          sequence: null,
          occurred_at: "2026-12-11T08:00:00Z",
          raised_at: "2026-12-11T08:00:00Z",
          acknowledged_by: null,
          acknowledged_at: null,
          note: null,
        },
      ],
    };
    const entry = (sequence: number) => ({
      sequence,
      at: "2026-12-11T08:00:00Z",
      code: "FNN.16004.1",
      repetitions: null,
      arguments: [],
    });
    const routes = (user = dispatcher, changes = {}) => ({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: user },
      [`GET /api/v1/gateways/${recipient}`]: { body: { ...gateway, ...changes } },
      [`GET /api/v1/gateways/${recipient}/state`]: { body: state },
      [`GET /api/v1/gateways/${recipient}/log`]: {
        body: { entries: [entry(9), entry(4)], next: null },
      },
    });

    it("shows clock drift, lost log entries and what erasure removed", async () => {
      serve(routes());
      desk(`#gateway/${recipient}`);
      expect(await screen.findByText(/30 min behind the desk/)).toBeTruthy();
      expect(await screen.findByText("4 older entries lost")).toBeTruthy();
      expect(screen.getByText("Erased with the household")).toBeTruthy();
    });

    it("refreshes the state with one order and its dispatch", async () => {
      const calls = serve({
        ...routes(),
        "POST /api/v1/orders": { status: 201, body: { id: "11" } },
        "POST /api/v1/orders/11/dispatches": { status: 202, body: { number: 1 } },
      });
      desk(`#gateway/${recipient}`);
      await userEvent.click(await screen.findByRole("button", { name: "Refresh state" }));
      await waitFor(() => expect(window.location.hash).toMatch(/^#order\/11\?/));
      const posts = calls.filter((c) => c.method === "POST");
      expect(posts).toHaveLength(2);
      const body = await posts[0]?.clone().json();
      expect(body).toMatchObject({ kind: "state", revision: 3, recipient });
      expect(body).not.toHaveProperty("window_start");
      expect(await posts[1]?.clone().json()).toEqual({ after: 0 });
    });

    it("closes an alarm with a note", async () => {
      const calls = serve({
        ...routes(),
        "POST /api/v1/alarms/7/acknowledge": { body: null },
      });
      desk(`#gateway/${recipient}`);
      await userEvent.click(await screen.findByText("Acknowledge"));
      await userEvent.type(screen.getByLabelText("What was done"), "NTP restored");
      await userEvent.click(screen.getByRole("button", { name: "Close alarm" }));
      await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
      const post = calls.find((c) => c.method === "POST");
      expect(await post?.clone().json()).toEqual({ note: "NTP restored" });
    });

    it("gives a viewer no read and no acknowledgement (SR-004)", async () => {
      serve(routes({ ...dispatcher, writable: false }));
      desk(`#gateway/${recipient}`);
      await screen.findByText(/30 min behind/);
      expect(screen.queryByRole("button", { name: "Refresh state" })).toBeNull();
      expect(screen.queryByText("Acknowledge")).toBeNull();
    });

    it("narrows the directory to silent gateways", async () => {
      const calls = serve({
        ...routes(),
        "GET /api/v1/gateways": { body: { gateways: [], next: null } },
      });
      desk("#routes?health=silent");
      await screen.findByText(/No gateways match/);
      const list = calls.find((c) => new URL(c.url).pathname === "/api/v1/gateways");
      const query = new URL(list?.url ?? "").searchParams;
      const age = Date.now() - Date.parse(query.get("contact_before") ?? "");
      expect(Math.round(age / 3_600_000)).toBe(24);
      expect(query.has("health")).toBe(false);
      expect(query.get("status")).toBe("active");
    });

    it("warns before a certificate expires and filters by it", async () => {
      const calls = serve({
        ...routes(),
        "GET /api/v1/gateways": {
          body: { gateways: [{ ...demo, certificate_expires: soon }], next: null },
        },
      });
      desk("#routes?health=certificate");
      expect(await screen.findByText("Certificate expires in 10 days")).toBeTruthy();
      const list = calls.find((c) => new URL(c.url).pathname === "/api/v1/gateways");
      const query = new URL(list?.url ?? "").searchParams;
      const ahead = Date.parse(query.get("certificate_before") ?? "") - Date.now();
      expect(Math.round(ahead / 86_400_000)).toBe(90);
    });

    it("offers no order to a gateway without the WAN-API", async () => {
      serve(routes(dispatcher, { tr_edition: "1.1" }));
      desk(`#gateway/${recipient}`);
      expect(await screen.findByText(/This gateway takes no orders/)).toBeTruthy();
      await screen.findByText(/30 min behind/);
      expect(screen.queryByRole("link", { name: "New order" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Refresh state" })).toBeNull();
    });
  });
});
