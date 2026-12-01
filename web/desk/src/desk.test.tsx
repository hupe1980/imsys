import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { desk, dispatcher, serve } from "./test-support";

const credentialMode = { body: { sign_in: "credential" } };
const page = (reads: unknown[]) => ({ body: { reads, next: null, previous: null } });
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
      "GET /api/v1/reads": page([
        {
          id: "7",
          state: "pending",
          recipient: "0e5453540000000001",
          window_start: 0,
          revision: 1,
          changed: false,
          name: "Demo",
          receipt: null,
        },
      ]),
    });
    desk("#queue");
    await screen.findByRole("link", { name: "#7" });
    expect(screen.getByText("ada · Viewer")).toBeTruthy();
    expect(screen.queryByRole("link", { name: /New read/ })).toBeNull();
  });

  it("forgets the credential and drafts when the session ends (SR-004)", async () => {
    sessionStorage.setItem("imsys-draft:0e5453540000000001:1:0", "ref");
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { status: 401, body: { detail: "Sign in." } },
    });
    desk("#queue");
    await screen.findByRole("heading", { name: "Employee sign-in" });
    await waitFor(() => expect(sessionStorage.length).toBe(0));
  });

  it("explains a lookup it cannot use", async () => {
    serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/reads": page([]),
    });
    desk("#queue");
    await screen.findByText("No reads match this view.");
    await userEvent.type(screen.getByLabelText("Recipient or #read ID"), "not-a-gateway");
    await userEvent.click(screen.getByRole("button", { name: "Find reads" }));
    expect((await screen.findByRole("alert")).textContent).toBe(
      "Enter an 18-digit gateway recipient or a read ID beginning with #.",
    );
  });

  it("submits a read with its reference in the body and Idempotency-Key", async () => {
    const calls = serve({
      "GET /desk.json": credentialMode,
      "GET /api/v1/session": { body: dispatcher },
      "GET /api/v1/gateways?status=active": {
        body: {
          gateways: [{ recipient: "0e5453540000000001", name: "Demo", revision: 3, active: true }],
          next: null,
        },
      },
      "POST /api/v1/reads": { status: 201, body: { id: "9" } },
      "GET /api/v1/reads/9": { status: 404, body: { detail: "gone" } },
    });
    desk("#new");
    await userEvent.click(await screen.findByRole("button", { name: "Queue read" }));
    await waitFor(() => expect(window.location.hash).toBe("#job/9"));
    const post = calls.find((c) => c.method === "POST");
    const body = (await post?.clone().json()) as { client_reference: string; revision: number };
    expect(body.revision).toBe(3);
    expect(post?.headers.get("Idempotency-Key")).toBe(JSON.stringify(body.client_reference));
    expect(post?.headers.get("Authorization")).toBe("Bearer secret");
  });
});
