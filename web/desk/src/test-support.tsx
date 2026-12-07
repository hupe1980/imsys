import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import { vi } from "vitest";
import { App } from "./App";
import { FeedbackProvider } from "./feedback";
import { SessionProvider } from "./session";

type Answer = { status?: number; body: unknown };

/** Answer the desk's requests from a table of `METHOD path` → answer. */
export function serve(routes: Record<string, Answer | ((request: Request) => Answer)>) {
  const calls: Request[] = [];
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const request =
      input instanceof Request ? input : new Request(new URL(String(input), "http://desk"), init);
    calls.push(request);
    const url = new URL(request.url, "http://desk");
    const route =
      routes[`${request.method} ${url.pathname}${url.search}`] ??
      routes[`${request.method} ${url.pathname}`];
    const answer = typeof route === "function" ? route(request) : route;
    if (!answer) return new Response(JSON.stringify({ detail: "No such route" }), { status: 404 });
    const status = answer.status ?? 200;
    return new Response(JSON.stringify(answer.body), {
      status,
      headers: {
        "Content-Type": status >= 400 ? "application/problem+json" : "application/json",
      },
    });
  });
  return calls;
}

export const dispatcher = {
  employee: "ada",
  employee_id: "ada",
  writable: true,
  has_scope: true,
  csrf: null,
};

export function desk(hash = "#orders") {
  window.location.hash = hash;
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <FeedbackProvider>
        <SessionProvider fallback={<p>Connecting…</p>}>
          <App />
        </SessionProvider>
      </FeedbackProvider>
    </QueryClientProvider>,
  );
}
