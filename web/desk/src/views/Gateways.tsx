import { useQuery } from "@tanstack/react-query";
import type { FormEvent } from "react";
import { api, data, type Schemas } from "../api/client";
import { EXPIRY_DAYS, expiresSoon, instant, utcDay } from "../format";
import { LOOK_AGAIN } from "../queues";
import { go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Button,
  Choice,
  Disclosure,
  Facts,
  Field,
  Hex,
  ListPane,
  Loading,
  Note,
  Onward,
  Pages,
  Panel,
  State,
  Table,
  Tag,
  Time,
  Title,
} from "../ui";
import { t } from "../words";
import { GatewayState } from "./GatewayState";
import { Unavailable } from "./Unavailable";

const standing = (active: boolean) => <State state={active ? "active" : "retired"} />;

/** Says so when the gateway's certificate ends soon, or has ended. */
function Expiry({ end }: { end: string }) {
  const days = expiresSoon(end);
  if (days === null) return null;
  return days < 0 ? <State state="expired" /> : <Tag tone="soon">{t.gateways.expires(days)}</Tag>;
}

/** Orders travel over the WAN-API, which starts with TR-03109-1 v2.0. */
export const takesOrders = (gateway: Pick<Schemas["Gateway"], "active" | "tr_edition">) =>
  gateway.active && gateway.tr_edition === "2.0";

export function Health({ gateway }: { gateway: Schemas["GatewaySummary"] }) {
  const clock = gateway.clock_synchronized;
  return (
    <span className="flex flex-wrap gap-1.5">
      {gateway.open_alarms ? <State state="alarm" /> : null}
      {clock === null ? <Tag>{t.gateways.notRead}</Tag> : null}
      {clock === true && !gateway.open_alarms ? <State state="synchronized" /> : null}
      {clock === false ? <State state="unsynchronized" /> : null}
      {gateway.active ? <Expiry end={gateway.certificate_expires} /> : null}
    </span>
  );
}

const fromNow = (days: number) =>
  `${new Date(Date.now() + days * 86_400_000).toISOString().slice(0, 19)}Z`;

/** What needs attention, as the API's filters. */
export const healthFilters: Record<keyof typeof t.gateways.health, () => Record<string, string>> = {
  alarm: () => ({ alarm: "open" }),
  clock: () => ({ clock: "unsynchronized" }),
  silent: () => ({ status: "active", contact_before: fromNow(-1) }),
  certificate: () => ({ status: "active", certificate_before: fromNow(EXPIRY_DAYS) }),
};

function useGateways(query: URLSearchParams) {
  return useQuery({
    queryKey: ["gateways", query.toString()],
    queryFn: () => {
      const { health = "", ...filters } = Object.fromEntries(query);
      const attention = healthFilters[health as keyof typeof healthFilters]?.();
      return data(api.GET("/gateways", { params: { query: { ...attention, ...filters } } }));
    },
    refetchInterval: LOOK_AGAIN,
  });
}

/** The directory's filters on a gateway's page, without the page of its own history. */
function directoryOf(query: URLSearchParams) {
  const directory = new URLSearchParams(query);
  directory.delete("before");
  return directory;
}

/** The gateways of the view a gateway was opened from, beside it. */
export function GatewaysPane({ current, query }: { current: string; query: URLSearchParams }) {
  const directory = directoryOf(query);
  const page = useGateways(directory);
  if (!page.data?.gateways.length) return null;
  return (
    <ListPane
      label={t.gateways.pane}
      rows={page.data.gateways.map((gateway) => ({
        key: gateway.recipient,
        href: link(`gateway/${gateway.recipient}`, directory),
        current: gateway.recipient === current,
        content: (
          <>
            <span className="font-semibold">{gateway.name}</span>
            <Health gateway={gateway} />
          </>
        ),
      }))}
    />
  );
}

export function Gateways({ query }: { query: URLSearchParams }) {
  const page = useGateways(query);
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
      <Title>{t.gateways.title}</Title>
      <Panel>
        <form className="mb-3 flex flex-wrap items-end gap-3" onSubmit={search}>
          <Field
            search
            label={t.gateways.search}
            name="search"
            maxLength={128}
            defaultValue={query.get("search") ?? ""}
          />
          <Choice
            label={t.gateways.status}
            name="status"
            value={query.get("status") ?? ""}
            options={[
              ["", t.gateways.all],
              ["active", t.marks.active],
              ["retired", t.marks.retired],
            ]}
          />
          <Choice
            label={t.gateways.attention}
            name="health"
            value={query.get("health") ?? ""}
            options={[["", t.gateways.anyHealth], ...Object.entries(t.gateways.health)]}
          />
          <Field
            label={t.gateways.firmware}
            name="firmware"
            maxLength={256}
            defaultValue={query.get("firmware") ?? ""}
            placeholder={t.gateways.exact}
          />
          <Button type="submit">{t.gateways.submit}</Button>
          {query.size ? (
            <ActionLink look="quiet" href="#routes">
              {t.gateways.clear}
            </ActionLink>
          ) : null}
        </form>
        {page.data ? (
          <>
            <p role="status" className="mb-1 text-callout text-text-2">
              {t.gateways.count(gateways.length)}
            </p>
            <Table
              headers={t.gateways.columns}
              empty={query.size ? t.gateways.noMatch : t.gateways.empty}
              rows={gateways.map((gateway) => ({
                key: gateway.recipient,
                cells: [
                  <span key="n" className="flex flex-col">
                    <a className="font-semibold" href={link(`gateway/${gateway.recipient}`, query)}>
                      {gateway.name}
                    </a>
                    <span className="num text-callout text-text-2">
                      {gateway.recipient} · {t.view.revision(gateway.revision)}
                      {gateway.tr_edition === "2.0" ? null : ` · TR v${gateway.tr_edition}`}
                    </span>
                  </span>,
                  <Health key="h" gateway={gateway} />,
                  gateway.firmware ?? t.view.none,
                  gateway.last_contact ? (
                    <Time key="c" at={gateway.last_contact} />
                  ) : (
                    t.gateways.never
                  ),
                  standing(gateway.active),
                ],
              }))}
            />
            <Pages
              first={query.has("after") && link("routes", query, { after: null })}
              next={
                page.data.next && [
                  link("routes", query, { after: page.data.next }),
                  t.view.nextPage,
                ]
              }
            />
          </>
        ) : (
          <Loading />
        )}
      </Panel>
    </>
  );
}

function Identity({ gateway: g }: { gateway: Schemas["Gateway"] }) {
  return (
    <Panel title={t.gateway.identity}>
      <Facts
        items={[
          [t.gateway.revision, g.revision],
          [t.gateway.edition, g.tr_edition === "2.0" ? "v2.0" : t.gateway.withoutWan(g.tr_edition)],
          !!g.tr_certificate && [t.gateway.trCertificate, g.tr_certificate],
          [
            t.gateway.certificate,
            <span key="t" className="flex flex-wrap items-center gap-2">
              {t.gateway.validUntil(instant(g.certificate_expires))}
              {g.active ? <Expiry end={g.certificate_expires} /> : null}
            </span>,
          ],
          [t.gateway.pin, <Hex key="p">{g.pin}</Hex>],
          [
            t.gateway.meteringPoint,
            g.installation?.metering_point ?? (
              <span key="m" className="text-text-2">
                {t.gateway.unbound}
              </span>
            ),
          ],
          !!g.installation?.units.length && [t.gateway.units, g.installation.units.join(", ")],
          !!g.installation && [
            t.gateway.controlPath,
            g.installation.control_path ? (
              [
                t.gateway.paths[g.installation.control_path],
                g.installation.relay_contacts && t.gateway.relays,
              ]
                .filter(Boolean)
                .join(", ")
            ) : (
              <span key="c" className="text-text-2">
                {t.gateway.noPath}
              </span>
            ),
          ],
          !!g.installation?.zero_feed_in_since && [
            t.gateway.zeroFeedIn,
            utcDay(g.installation.zero_feed_in_since),
          ],
        ]}
      />
    </Panel>
  );
}

function History({ gateway: g, query }: { gateway: Schemas["Gateway"]; query: URLSearchParams }) {
  const page = `gateway/${g.recipient}`;
  return (
    <Panel title={t.gateway.history}>
      <Table
        headers={t.gateway.historyColumns}
        empty={t.gateway.historyEmpty}
        rows={g.history.revisions.map((entry) => ({
          key: String(entry.revision),
          cells: [
            <span key="r" className="flex flex-col items-start">
              <strong className="font-semibold">{entry.revision}</strong>
              {standing(entry.active)}
            </span>,
            <div key="c">
              <strong className="font-semibold">{entry.name}</strong>
              <p>{entry.reason}</p>
              <Disclosure summary={t.gateway.certificateDetail}>
                <Hex>{entry.pin}</Hex>
                <p className="text-text-2">
                  {t.gateway.validUntil(instant(entry.certificate_expires))} · TR-03109-1 v
                  {entry.tr_edition}
                </p>
              </Disclosure>
            </div>,
            <span key="x" className="flex flex-col wrap-anywhere">
              {entry.receipt}
              <span>{entry.actor}</span>
              <Time at={entry.at} />
            </span>,
          ],
        }))}
      />
      <Pages
        first={query.has("before") && link(page, query, { before: null })}
        next={g.history.next && [link(page, query, { before: g.history.next }), t.view.nextPage]}
      />
    </Panel>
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
  if (!gateway.data) return <Loading rows={8} />;
  const g = gateway.data;
  const from = link(`gateway/${recipient}`, query).slice(1);
  return (
    <>
      <Onward back href={link("routes", directoryOf(query))}>
        {t.gateways.title}
      </Onward>
      <Title
        detail={
          <span className="num">
            {g.recipient} · {standing(g.active)}
          </span>
        }
        action={
          <>
            <ActionLink href={link("orders", { recipient, from })}>{t.gateway.orders}</ActionLink>
            {user.writable && takesOrders(g) ? (
              <ActionLink look="primary" href={link("new", { recipient, from })}>
                {t.orders.create}
              </ActionLink>
            ) : null}
          </>
        }
      >
        {g.name}
      </Title>
      {g.active && g.tr_edition !== "2.0" ? (
        <div className="mb-4">
          <Note tone="info">{t.gateway.noOrders}</Note>
        </div>
      ) : null}
      <GatewayState recipient={recipient} revision={g.revision} orders={takesOrders(g)}>
        <Identity gateway={g} />
      </GatewayState>
      <History gateway={g} query={query} />
    </>
  );
}
