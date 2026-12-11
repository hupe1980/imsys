// Views are hash routes in the form the organization sign-in may return to
// (`#orders?…`, `#order/7`): the desk's server checks that grammar before redirecting.
// A new filter needs a link in `links.json`, which the server's check is tested against.
import { useSyncExternalStore } from "react";

export interface Route {
  page: string;
  query: URLSearchParams;
}

export function parse(hash: string): Route {
  const [page = "", query = ""] = hash.replace(/^#/, "").split("?");
  return { page: page || "orders", query: new URLSearchParams(query) };
}

type Updates = Record<string, string | number | null | undefined>;

/** A hash link to `page` with `query`, after applying `updates` (empty removes). */
export function link(
  page: string,
  query: URLSearchParams | Record<string, string> = {},
  updates: Updates = {},
): string {
  const params = new URLSearchParams(query);
  for (const [key, value] of Object.entries(updates)) {
    if (value === null || value === undefined || value === "") params.delete(key);
    else params.set(key, String(value));
  }
  const text = params.toString();
  return `#${page}${text ? `?${text}` : ""}`;
}

export function go(href: string) {
  window.location.hash = href;
}

function subscribe(changed: () => void) {
  window.addEventListener("hashchange", changed);
  return () => window.removeEventListener("hashchange", changed);
}

export function useHash(): string {
  return useSyncExternalStore(subscribe, () => window.location.hash);
}

/** Where a view opened from a gateway's page returns to, if anywhere. */
export function gatewayReturn(query: URLSearchParams): string {
  const from = query.get("from") ?? "";
  return /^gateway\/[a-f0-9]{18}(?:\?|$)/.test(from) ? `#${from}` : "";
}
