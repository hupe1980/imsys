// The work queues in the rail: what waits for a person. Each is a list the desk already has, with
// its filters set, so a count and its list cannot disagree.
import { useQuery } from "@tanstack/react-query";
import { api, data, type Schemas } from "./api/client";
import { link, type Route } from "./route";

export type Queue = keyof Schemas["Queues"];

export const QUEUES: [Queue, page: "orders" | "routes", filters: Record<string, string>][] = [
  ["to_dispatch", "orders", { state: "pending", dispatch_state: "none" }],
  ["stopped", "orders", { state: "pending", dispatch_state: "stopped" }],
  ["failed", "orders", { state: "failed", recent: "true" }],
  ["in_force", "orders", { in_force: "true" }],
  ["alarm", "routes", { health: "alarm" }],
  ["clock", "routes", { health: "clock" }],
  ["silent", "routes", { health: "silent" }],
  ["certificate", "routes", { health: "certificate" }],
];

/** How often lists and counts look again while their tab is on screen. */
export const LOOK_AGAIN = 30_000;

export function useQueues(enabled: boolean) {
  return useQuery({
    queryKey: ["queues"],
    queryFn: () => data(api.GET("/queues")),
    enabled,
    refetchInterval: LOOK_AGAIN,
  }).data;
}

/** The service stops counting at 1000. */
export const amount = (count: number) => (count < 1000 ? String(count) : "999+");

export const queueLink = (queue: Queue) => {
  const [, page, filters] = QUEUES.find(([name]) => name === queue) ?? [queue, "orders", {}];
  return link(page, filters);
};

/** The queue a view shows, also from the detail of one of its rows. */
export function queueOf(area: "orders" | "routes" | null, { query }: Route): Queue | null {
  const shown = QUEUES.find(
    ([, page, filters]) =>
      page === area && Object.entries(filters).every(([key, value]) => query.get(key) === value),
  );
  return shown?.[0] ?? null;
}
