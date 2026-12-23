// Views are hash routes in the form the organization sign-in may return to
// (`#orders?…`, `#order/7`): the desk's server checks that grammar before redirecting.
// `links.json` holds what the server restores; sign-in with any other link opens the orders.
import { useSyncExternalStore } from "react";
import { flushSync } from "react-dom";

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

const watchers = new Set<() => void>();

// One listener for the whole desk: the rail and the view move in the same transition.
function onHash({ oldURL, newURL }: HashChangeEvent) {
  const changed = () => {
    for (const watcher of watchers) watcher();
  };
  const moved = parse(new URL(oldURL).hash).page !== parse(new URL(newURL).hash).page;
  // Only another page moves; a filter changes the list where it stands.
  if (!moved || !document.startViewTransition) return changed();
  // The next navigation skips a running one, which is no error.
  document.startViewTransition(() => flushSync(changed)).ready.catch(() => {});
}

function subscribe(watcher: () => void) {
  if (!watchers.size) window.addEventListener("hashchange", onHash);
  watchers.add(watcher);
  return () => {
    watchers.delete(watcher);
    if (!watchers.size) window.removeEventListener("hashchange", onHash);
  };
}

export function useHash(): string {
  return useSyncExternalStore(subscribe, () => window.location.hash);
}

/** Where a view opened from a gateway's page returns to, if anywhere. */
export function gatewayReturn(query: URLSearchParams): string {
  const from = query.get("from") ?? "";
  return /^gateway\/[a-f0-9]{18}(?:\?|$)/.test(from) ? `#${from}` : "";
}
