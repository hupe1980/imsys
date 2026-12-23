import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import links from "../links.json";
import { parse } from "./route";
import { desk, dispatcher, serve } from "./test-support";
import { healthFilters } from "./views/Gateways";
import { catalogue, choose, speak } from "./words";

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
      kind: catalogue.de.kinds,
      state: catalogue.de.states,
      dispatch_state: catalogue.de.dispatchStates,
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
          created_at: 1_797_000_000,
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

  it("looks an order up by recipient, number or whatever else the caller knows", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/orders": page([]),
    });
    desk("#orders");
    const lookup = async (text: string) => {
      const field = await screen.findByLabelText(catalogue.en.orders.query);
      await userEvent.clear(field);
      await userEvent.type(field, text);
      await userEvent.click(screen.getByRole("button", { name: "Find orders" }));
    };
    await lookup("0E5453540000000001");
    await waitFor(() => expect(window.location.hash).toBe("#orders?recipient=0e5453540000000001"));
    await lookup("mako-4711");
    await waitFor(() => expect(window.location.hash).toBe("#orders?search=mako-4711"));
    await lookup("#12");
    await waitFor(() => expect(window.location.hash).toBe("#order/12?search=mako-4711"));
  });

  it("counts what waits and opens it with one click", async () => {
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/queues": {
        body: {
          to_dispatch: 12,
          stopped: 0,
          failed: 3,
          in_force: 0,
          alarm: 1000,
          clock: 0,
          silent: 0,
          certificate: 0,
        },
      },
      "GET /api/v1/orders": page([]),
    });
    desk("#orders");
    expect(await screen.findByRole("link", { name: "Alarms 999+" })).toBeTruthy();
    const waiting = screen.getByRole("link", { name: "To dispatch 12" });
    await userEvent.click(waiting);
    await waitFor(() => expect(waiting.getAttribute("aria-current")).toBe("page"));
    await userEvent.click(screen.getByRole("link", { name: "Failed, 24 h 3" }));
    await waitFor(() =>
      expect(calls.some((c) => /state=failed&settled_after=20/.test(c.url))).toBe(true),
    );
  });

  it("dispatches a selection with one decision and names what stayed", async () => {
    const order = (id: string, more = {}) => ({
      id,
      state: "pending",
      kind: "state",
      recipient: demo.recipient,
      window_start: null,
      revision: 3,
      created_at: 1_797_000_000,
      changed: false,
      name: `Site ${id}`,
      receipt: null,
      limit: null,
      ...more,
    });
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/orders": page([
        order("7"),
        order("8", { receipt: { number: 2, state: "stopped" } }),
        order("9", { changed: true }),
        order("10", { receipt: { number: 1, state: "running" } }),
      ]),
      "POST /api/v1/orders/7/dispatches": { status: 202, body: { number: 1, state: "queued" } },
      "POST /api/v1/orders/8/dispatches": { status: 409, body: { detail: "Already decided." } },
    });
    desk("#orders?state=pending");
    // Only what can go out as it stands can be chosen.
    await userEvent.click(await screen.findByRole("button", { name: "Select all 2 on this page" }));
    await userEvent.click(screen.getByRole("button", { name: "Dispatch 2 orders" }));
    expect(calls.filter((c) => c.method === "POST")).toHaveLength(0);
    await userEvent.click(screen.getByRole("button", { name: "Dispatch now" }));
    expect(await screen.findByText("1 order dispatched.")).toBeTruthy();
    expect(screen.getByText("1 order not dispatched:")).toBeTruthy();
    expect(screen.getByText("Already decided.")).toBeTruthy();
    const posts = calls.filter((c) => c.method === "POST");
    expect(await Promise.all(posts.map((c) => c.clone().json()))).toEqual([
      { after: 0 },
      { after: 2 },
    ]);
    const kept = screen.getByRole("checkbox", { name: "Select order #8" }) as HTMLInputElement;
    expect(kept.checked).toBe(true);
  });

  it("finds one gateway of a large fleet and chooses none by itself", async () => {
    const other = { ...demo, recipient: "0e5453540000000002", name: "Hafenstraße 9" };
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways": (request) => ({
        body: { gateways: request.url.includes("search=Haf") ? [other] : [demo, other], next: "x" },
      }),
      "POST /api/v1/orders": { status: 201, body: { id: "9" } },
      "GET /api/v1/orders/9": { status: 404, body: { detail: "gone" } },
    });
    desk("#new");
    const field = await screen.findByRole("combobox", { name: "Commissioned gateway" });
    expect((field as HTMLInputElement).value).toBe("");
    await userEvent.type(field, "Haf");
    await waitFor(() => expect(calls.some((c) => c.url.includes("search=Haf"))).toBe(true));
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(1));
    await userEvent.click(screen.getByRole("option", { name: /Hafenstraße 9/ }));
    await userEvent.click(screen.getByRole("button", { name: "Place order" }));
    await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
    const post = calls.find((c) => c.method === "POST");
    expect(await post?.clone().json()).toMatchObject({ recipient: other.recipient });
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

  it("orders a limit, or its lift, without a window", async () => {
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways?status=active": { body: { gateways: [demo], next: null } },
      "POST /api/v1/orders": { status: 409, body: { detail: "No control path." } },
    });
    desk("#new?kind=limit");
    const power = await screen.findByLabelText("At most (watts)");
    await userEvent.clear(power);
    await userEvent.type(power, "3000");
    await userEvent.click(screen.getByRole("button", { name: "Place order" }));
    await screen.findByText("No control path.");
    await userEvent.selectOptions(screen.getByLabelText("What should apply"), "Lift the limit");
    await userEvent.click(screen.getByRole("button", { name: "Place order" }));
    const posts = () => calls.filter((c) => c.method === "POST");
    await waitFor(() => expect(posts()).toHaveLength(2));
    const [cap, lift] = await Promise.all(posts().map((c) => c.clone().json()));
    expect(cap.limit).toEqual({
      direction: "consumption",
      max_power_watts: 3000,
      duration_seconds: 900,
      test: false,
    });
    expect(lift.limit).toEqual({ direction: "consumption", test: false });
    expect(cap).not.toHaveProperty("window_start");
    // Another limit is another order.
    expect(cap.client_reference).not.toBe(lift.client_reference);
  });

  it("proves a limit from the gateway's log and says when it ended", async () => {
    const limit = {
      direction: "consumption",
      max_power_watts: 4200,
      duration_seconds: 900,
      test: false,
      control_path: "box",
      sent_at: 1_797_840_000,
      sent_sequence: 1880,
      answered_at: 1_797_840_001,
      answered_sequence: 1881,
      ends_at: 1_797_840_901,
      ended_at: 1_797_840_300,
      end_reason: "replaced",
    };
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/orders/5": {
        body: {
          id: "5",
          state: "completed",
          kind: "limit",
          limit,
          recipient: demo.recipient,
          pin: "a".repeat(64),
          window_start: null,
          created_at: 1_797_000_000,
          revision: 1,
          created_by: "mako",
          created_by_id: "mako",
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
    desk("#order/5");
    expect(await screen.findByRole("heading", { name: "Limit ended" })).toBeTruthy();
    expect(screen.getByText("log entry 1881")).toBeTruthy();
    expect(screen.getByText("replaced by a new limit")).toBeTruthy();
    expect(screen.getByText(/4,200\sW/)).toBeTruthy();
    expect(screen.queryByText("Open gateway log")).toBeNull();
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
          created_at: 1_797_000_000,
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
    expect(screen.getByText("Refusal TST.1.0")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Place a new order" }).getAttribute("href")).toBe(
      "#new?recipient=0e5453540000000001&kind=historic&first=900",
    );
    expect(document.body.textContent).not.toMatch(/Wh|Import|Meter records/);
  });

  describe("dispatching", () => {
    const order = {
      id: "7",
      state: "pending",
      kind: "historic",
      recipient: demo.recipient,
      pin: "a".repeat(64),
      window_start: 900,
      created_at: 1_797_000_000,
      revision: 3,
      created_by: "ada",
      created_by_id: "ada",
      erased: false,
      can_dispatch: true,
      callback_available: true,
      receipts: [],
      gateway_name: "Demo",
      current_revision: 3,
      active: true,
      attempts: [],
    };
    const receipt = { number: 1, state: "queued", attempts: 0 };
    const start = () => {
      const calls = serve({
        "GET /desk.json": credentialMode,
        "GET /api/v1/session": { body: dispatcher },
        "GET /api/v1/orders/7": { body: order },
        "POST /api/v1/orders/7/dispatches": { status: 202, body: receipt },
      });
      desk("#order/7");
      return () => calls.filter((c) => c.method === "POST");
    };

    it("asks first and shows what goes out", async () => {
      const posts = start();
      await userEvent.click(await screen.findByRole("button", { name: "Dispatch order" }));
      const dialog = await screen.findByRole("alertdialog", {
        name: "Send order #7 to the gateway?",
      });
      expect(dialog.textContent).toContain("Historic export");
      expect(dialog.textContent).toContain(demo.recipient);
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(posts()).toHaveLength(0);
    });

    it("sends the reviewed decision once confirmed", async () => {
      const posts = start();
      await userEvent.click(await screen.findByRole("button", { name: "Dispatch order" }));
      await userEvent.click(await screen.findByRole("button", { name: "Dispatch now" }));
      await waitFor(() => expect(posts()).toHaveLength(1));
      expect(await posts()[0]?.clone().json()).toEqual({ after: 0 });
    });
  });

  describe("the keyboard and the language", () => {
    const start = () => {
      serve({
        "GET /desk.json": credentialMode,
        "GET /api/v1/session": { body: dispatcher },
        "GET /api/v1/orders": page([]),
        "GET /api/v1/gateways": { body: { gateways: [], next: null } },
      });
      desk("#orders");
      return screen.findByText("No orders match this view.");
    };
    afterEach(() => speak("en"));

    it("goes to an area with g and its letter, and to the search with /", async () => {
      await start();
      await userEvent.keyboard("gv");
      expect(window.location.hash).toBe("#routes");
      await screen.findByText("You have no assigned gateways.");
      await userEvent.keyboard("/");
      expect(document.activeElement).toBe(screen.getByLabelText(catalogue.en.gateways.search));
    });

    it("opens an order by its number from the palette", async () => {
      await start();
      await userEvent.keyboard("{Control>}k{/Control}");
      await userEvent.type(
        await screen.findByPlaceholderText(catalogue.en.palette.placeholder),
        "#42",
      );
      await screen.findByRole("menuitem", { name: "Open order #42" });
      await userEvent.keyboard("{Enter}");
      await waitFor(() => expect(window.location.hash).toBe("#order/42"));
    });

    it("speaks German when chosen, and says so to the browser", async () => {
      await start();
      act(() => choose("de"));
      expect(await screen.findByRole("heading", { name: "Aufträge" })).toBeTruthy();
      expect(document.documentElement.lang).toBe("de");
    });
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
      expect(await screen.findByText(/30\smin behind the desk/)).toBeTruthy();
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
      await screen.findByText(/30\smin behind/);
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
      await screen.findByText(/30\smin behind/);
      expect(screen.queryByRole("link", { name: "New order" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Refresh state" })).toBeNull();
    });
  });
});
