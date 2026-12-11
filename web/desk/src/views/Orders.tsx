import { useQuery } from "@tanstack/react-query";
import type { FormEvent } from "react";
import { api, data } from "../api/client";
import { useAction } from "../feedback";
import { utc } from "../format";
import { gatewayReturn, go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Actions,
  Back,
  Button,
  Choice,
  dispatchStates,
  Field,
  Hex,
  kinds,
  Panel,
  Pill,
  states,
  Table,
  Title,
} from "../ui";
import { Loading, Unavailable } from "./Unavailable";

const FILTERS = ["kind", "state", "dispatch_state", "recipient", "pin", "before", "after"] as const;

export function orderLink(id: string, query: URLSearchParams | Record<string, string> = {}) {
  return (
    <a className="font-mono font-semibold" href={link(`order/${id}`, query)}>
      #{id}
    </a>
  );
}

export function Orders({ query }: { query: URLSearchParams }) {
  const user = useUser();
  // The hash also carries navigation state (`from`); the API takes only its filters.
  const filters = Object.fromEntries(
    FILTERS.flatMap((key) => (query.has(key) ? [[key, query.get(key) ?? ""]] : [])),
  );
  const page = useQuery({
    queryKey: ["orders", filters],
    queryFn: () => data(api.GET("/orders", { params: { query: filters } })),
  });
  const { run } = useAction();
  const gateway = gatewayReturn(query);
  const unset = { before: null, after: null };

  const lookup = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    run(() => {
      const value = String(form.get("query") ?? "")
        .trim()
        .toLowerCase();
      if (/^#[1-9]\d*$/.test(value)) return go(link(`order/${value.slice(1)}`, query));
      if (value && !/^[a-f0-9]{18}$/.test(value))
        throw Error("Enter an 18-digit gateway recipient or an order ID beginning with #.");
      go(
        link("orders", query, {
          recipient: value,
          kind: String(form.get("kind") ?? ""),
          dispatch_state: String(form.get("dispatch_state") ?? ""),
          pin: value === (query.get("recipient") ?? "") ? query.get("pin") : null,
          ...unset,
        }),
      );
    });
  };
  const fingerprint = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const pin = String(new FormData(event.currentTarget).get("pin") ?? "").toLowerCase();
    go(link("orders", query, { pin, ...unset }));
  };

  if (page.error) return <Unavailable error={page.error} page="orders" />;
  const current = query.get("state") ?? "";
  return (
    <>
      {gateway ? <Back href={gateway}>Gateway details</Back> : null}
      <Title
        kicker="GWA / Operations"
        action={
          user.writable ? (
            <ActionLink
              tone="primary"
              href={link(
                "new",
                {},
                {
                  recipient: query.get("recipient"),
                  from: query.size ? link("orders", query).slice(1) : null,
                },
              )}
            >
              ＋ New order
            </ActionLink>
          ) : null
        }
        detail="Gateways deliver meter values straight to their EMT; state and logs come back here."
      >
        Orders
      </Title>
      <Panel>
        <nav
          aria-label="Filter by status"
          className="tabs -mx-5 mb-5 flex gap-1 overflow-x-auto border-b border-line px-5 sm:mx-0 sm:px-0"
        >
          {Object.entries({ "": "All orders", ...states }).map(([state, name]) => (
            <a
              key={state}
              href={link("orders", query, { state, ...unset })}
              aria-current={state === current ? "page" : undefined}
              className="-mb-px shrink-0 border-b-2 border-transparent px-3 py-2 font-medium text-muted hover:text-ink hover:no-underline aria-[current=page]:border-accent aria-[current=page]:text-ink"
            >
              {name}
            </a>
          ))}
        </nav>
        <form className="mb-4 flex flex-wrap items-end gap-3" onSubmit={lookup}>
          <Field
            label="Recipient or #order ID"
            name="query"
            placeholder="18 hex digits or #123"
            defaultValue={query.get("recipient") ?? ""}
          />
          <Choice
            label="Kind"
            name="kind"
            value={query.get("kind") ?? ""}
            options={[["", "All kinds"], ...Object.entries(kinds)]}
          />
          <Choice
            label="Dispatch status"
            name="dispatch_state"
            value={query.get("dispatch_state") ?? ""}
            options={[["", "All dispatches"], ...Object.entries(dispatchStates)]}
          />
          <Button type="submit">Find orders</Button>
          {query.has("recipient") ? (
            <ActionLink
              tone="quiet"
              href={link("orders", query, { recipient: null, pin: null, ...unset })}
            >
              Clear recipient
            </ActionLink>
          ) : null}
        </form>
        {query.has("recipient") && !query.has("pin") ? (
          <details className="mb-4">
            <summary className="cursor-pointer font-medium text-accent">
              Filter by certificate
            </summary>
            <form className="mt-3 flex flex-wrap items-end gap-3" onSubmit={fingerprint}>
              <Field
                label="SHA-256 fingerprint"
                name="pin"
                required
                pattern="[0-9a-fA-F]{64}"
                minLength={64}
                maxLength={64}
              />
              <Button type="submit">Apply fingerprint</Button>
            </form>
          </details>
        ) : null}
        {query.has("pin") ? (
          <p className="mb-4 text-sm">
            Certificate <Hex>{query.get("pin") ?? ""}</Hex> ·{" "}
            <a href={link("orders", query, { pin: null, ...unset })}>Clear certificate</a>
          </p>
        ) : null}
        {page.data ? (
          <>
            <Table
              headers={["Order", "Kind", "Outcome", "Dispatch", "Gateway", "Window start (UTC)"]}
              empty="No orders match this view."
              rows={page.data.orders.map((order) => ({
                key: order.id,
                cells: [
                  orderLink(order.id, query),
                  <span key="k" className="whitespace-nowrap">
                    {kinds[order.kind]}
                  </span>,
                  <Pill
                    key="s"
                    state={order.state === "pending" && order.changed ? "changed" : order.state}
                  />,
                  order.receipt ? <Pill key="r" state={order.receipt.state} /> : "—",
                  <span key="g" className="flex flex-col">
                    <span className="font-medium">{order.name}</span>
                    <span className="text-xs text-muted">
                      <code>{order.recipient}</code> · Rev {order.revision}
                    </span>
                  </span>,
                  <span key="w" className="whitespace-nowrap">
                    {order.window_start == null ? "—" : utc(order.window_start)}
                  </span>,
                ],
              }))}
            />
            <Actions>
              {page.data.previous ? (
                <ActionLink
                  href={link("orders", query, { before: null, after: page.data.previous })}
                >
                  ← Newer orders
                </ActionLink>
              ) : null}
              {page.data.next ? (
                <ActionLink href={link("orders", query, { after: null, before: page.data.next })}>
                  Older orders →
                </ActionLink>
              ) : null}
              {query.has("before") || query.has("after") ? (
                <ActionLink tone="quiet" href={link("orders", query, unset)}>
                  First page
                </ActionLink>
              ) : null}
            </Actions>
          </>
        ) : (
          <Loading />
        )}
      </Panel>
    </>
  );
}
