import { useQuery } from "@tanstack/react-query";
import type { FormEvent } from "react";
import { api, data, type Schemas } from "../api/client";
import { instant } from "../format";
import { go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Actions,
  Back,
  Button,
  Choice,
  Facts,
  Field,
  Hex,
  Panel,
  Pill,
  Table,
  Title,
} from "../ui";
import { GatewayState } from "./GatewayState";
import { Loading, Unavailable } from "./Unavailable";

const state = (active: boolean) => <Pill state={active ? "active" : "retired"} />;

function Health({ gateway }: { gateway: Schemas["GatewaySummary"] }) {
  const clock = gateway.clock_synchronized;
  return (
    <span className="flex flex-wrap gap-1.5">
      {gateway.open_alarms ? <Pill state="alarm" /> : null}
      {clock === null ? (
        <span className="text-muted">Not read</span>
      ) : clock ? (
        gateway.open_alarms ? null : (
          <Pill state="synchronized" />
        )
      ) : (
        <Pill state="unsynchronized" />
      )}
    </span>
  );
}

/** What needs attention, by name and as the API's filters. */
const healthFilters: Record<string, [string, () => Record<string, string>]> = {
  alarm: ["Open alarm", () => ({ alarm: "open" })],
  clock: ["Clock not synchronized", () => ({ clock: "unsynchronized" })],
  silent: [
    "No contact for 24 hours",
    () => ({ contact_before: `${new Date(Date.now() - 86_400_000).toISOString().slice(0, 19)}Z` }),
  ],
};

export function Gateways({ query }: { query: URLSearchParams }) {
  const health = query.get("health") ?? "";
  const page = useQuery({
    queryKey: ["gateways", query.toString()],
    queryFn: () => {
      const { health: _, ...filters } = Object.fromEntries(query);
      return data(
        api.GET("/gateways", {
          params: { query: { ...filters, ...healthFilters[health]?.[1]() } },
        }),
      );
    },
  });
  const search = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    go(
      link(
        "routes",
        {},
        {
          search: String(form.get("search") ?? "").trim(),
          status: String(form.get("status") ?? ""),
          health: String(form.get("health") ?? ""),
          firmware: String(form.get("firmware") ?? "").trim(),
        },
      ),
    );
  };
  if (page.error) return <Unavailable error={page.error} page="routes" />;
  const gateways = page.data?.gateways ?? [];
  return (
    <>
      <Title kicker="GWA / Commissioning">Gateway directory</Title>
      <Panel>
        <form className="mb-4 flex flex-wrap items-end gap-3" onSubmit={search}>
          <Field
            label="Gateway name or recipient"
            name="search"
            maxLength={128}
            defaultValue={query.get("search") ?? ""}
            placeholder="Name or recipient"
          />
          <Choice
            label="Inventory status"
            name="status"
            value={query.get("status") ?? ""}
            options={[
              ["", "All gateways"],
              ["active", "Active"],
              ["retired", "Retired"],
            ]}
          />
          <Choice
            label="Needs attention"
            name="health"
            value={health}
            options={[
              ["", "Any health"],
              ...Object.entries(healthFilters).map(([key, [text]]): [string, string] => [
                key,
                text,
              ]),
            ]}
          />
          <Field
            label="Firmware"
            name="firmware"
            maxLength={256}
            defaultValue={query.get("firmware") ?? ""}
            placeholder="Exact version"
          />
          <Button type="submit">Search</Button>
          {query.size ? (
            <ActionLink tone="quiet" href="#routes">
              Clear filters
            </ActionLink>
          ) : null}
        </form>
        {page.data ? (
          <>
            <p role="status" className="mb-2 text-sm text-muted">
              {gateways.length} {gateways.length === 1 ? "gateway" : "gateways"} on this page
            </p>
            <Table
              headers={["Gateway", "Health", "Firmware", "Last contact (UTC)", "Status"]}
              empty={
                query.size
                  ? "No gateways match these filters. Clear filters to see all assigned gateways."
                  : "You have no assigned gateways."
              }
              rows={gateways.map((gateway) => ({
                key: gateway.recipient,
                cells: [
                  <span key="n" className="flex flex-col">
                    <a className="font-medium" href={link(`gateway/${gateway.recipient}`, query)}>
                      {gateway.name}
                    </a>
                    <span className="text-xs text-muted">
                      <code>{gateway.recipient}</code> · Rev {gateway.revision}
                    </span>
                  </span>,
                  <Health key="h" gateway={gateway} />,
                  gateway.firmware ?? "—",
                  gateway.last_contact ? instant(gateway.last_contact) : "Never",
                  state(gateway.active),
                ],
              }))}
            />
            <Actions>
              {query.has("after") ? (
                <ActionLink tone="quiet" href={link("routes", query, { after: null })}>
                  First page
                </ActionLink>
              ) : null}
              {page.data.next ? (
                <ActionLink href={link("routes", query, { after: page.data.next })}>
                  Next page →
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

export function Gateway({ recipient, query }: { recipient: string; query: URLSearchParams }) {
  const user = useUser();
  const before = query.get("before");
  const gateway = useQuery({
    queryKey: ["gateway", recipient, before],
    queryFn: () =>
      data(
        api.GET("/gateways/{recipient}", {
          params: { path: { recipient }, query: before ? { before: Number(before) } : {} },
        }),
      ),
  });
  if (gateway.error) return <Unavailable error={gateway.error} page={`gateway/${recipient}`} />;
  if (!gateway.data) return <Loading />;
  const g = gateway.data;
  const directory = new URLSearchParams(query);
  directory.delete("before");
  const page = `gateway/${recipient}`;
  const from = link(page, query).slice(1);
  return (
    <>
      <Back href={link("routes", directory)}>Gateway directory</Back>
      <Title kicker="GWA / Gateway" detail={g.recipient} action={state(g.active)}>
        {g.name}
      </Title>
      <Panel title="Commissioned identity">
        <Facts
          items={[
            ["Current revision", g.revision],
            ["Peer SHA-256", <Hex key="p">{g.pin}</Hex>],
            [
              "Metering point",
              g.installation ? (
                <code key="m">{g.installation.metering_point}</code>
              ) : (
                <span key="m" className="text-muted">
                  Not bound. Delivery events will name only the gateway.
                </span>
              ),
            ],
            ...(g.installation?.units.length
              ? ([
                  [
                    "Controllable units",
                    <span key="u" className="flex flex-wrap gap-2">
                      {g.installation.units.map((unit) => (
                        <code key={unit}>{unit}</code>
                      ))}
                    </span>,
                  ],
                ] as [string, React.ReactNode][])
              : []),
          ]}
        />
        <Actions>
          <ActionLink href={link("orders", { recipient, from })}>
            Orders for this gateway
          </ActionLink>
          {user.writable && g.active ? (
            <ActionLink tone="primary" href={link("new", { recipient, from })}>
              New order
            </ActionLink>
          ) : null}
        </Actions>
      </Panel>
      <GatewayState recipient={recipient} revision={g.revision} active={g.active} />
      <Panel title="Revision history">
        <Table
          headers={["Revision", "Change", "Receipt"]}
          empty="No revisions on this page."
          rows={g.history.revisions.map((entry) => ({
            key: String(entry.revision),
            cells: [
              <span key="r" className="flex flex-col items-start gap-1">
                <strong>{entry.revision}</strong>
                {state(entry.active)}
              </span>,
              <span key="c" className="flex flex-col gap-1">
                <strong>{entry.name}</strong>
                <span>{entry.reason}</span>
                <details>
                  <summary className="cursor-pointer text-sm text-accent">Peer SHA-256</summary>
                  <Hex>{entry.pin}</Hex>
                </details>
              </span>,
              <span key="x" className="flex flex-col">
                <strong className="font-mono text-xs">{entry.receipt}</strong>
                <span>{entry.actor}</span>
                <span className="text-muted">{entry.at}</span>
              </span>,
            ],
          }))}
        />
        <Actions>
          {query.has("before") ? (
            <ActionLink tone="quiet" href={link(page, query, { before: null })}>
              First page
            </ActionLink>
          ) : null}
          {g.history.next ? (
            <ActionLink href={link(page, query, { before: g.history.next })}>
              Next page →
            </ActionLink>
          ) : null}
        </Actions>
      </Panel>
    </>
  );
}
