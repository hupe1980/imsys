import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { api, DeskError, data, type Schemas } from "../api/client";
import { useAction } from "../feedback";
import { slot, watts } from "../format";
import { LOOK_AGAIN } from "../queues";
import { gatewayReturn, go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Ask,
  Button,
  Choice,
  Disclosure,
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
  Time,
  Title,
} from "../ui";
import { t } from "../words";
import { Unavailable } from "./Unavailable";

const FILTERS = [
  "kind",
  "state",
  "dispatch_state",
  "recipient",
  "search",
  "in_force",
  "pin",
  "before",
  "after",
] as const;
type Row = Schemas["OrderSummary"];

export function orderLink(id: string, query: URLSearchParams | Record<string, string> = {}) {
  return (
    <a className="num font-semibold" href={link(`order/${id}`, query)}>
      #{id}
    </a>
  );
}

const aDayAgo = () => `${new Date(Date.now() - 86_400_000).toISOString().slice(0, 19)}Z`;

function useOrders(query: URLSearchParams) {
  // The hash also carries navigation state (`from`); the API takes only its filters.
  const filters = Object.fromEntries(
    FILTERS.flatMap((key) => (query.has(key) ? [[key, query.get(key) ?? ""]] : [])),
  );
  return useQuery({
    queryKey: ["orders", filters, query.has("recent")],
    queryFn: () =>
      data(
        api.GET("/orders", {
          params: {
            query: { ...filters, ...(query.has("recent") && { settled_after: aDayAgo() }) },
          },
        }),
      ),
    refetchInterval: LOOK_AGAIN,
  });
}

/** What an order asks for, in a line: a limit's power, or a window's start. */
function Asks({ order }: { order: Row }) {
  const { limit, window_start: start } = order;
  if (!limit && start == null) return null;
  return (
    <span className="num text-callout text-text-2">
      {limit ? (
        <>
          {t.order.limits.directions[limit.direction]} ·{" "}
          {limit.max_power_watts == null
            ? t.order.limits.ends_by.lifted
            : watts(limit.max_power_watts)}
        </>
      ) : start == null ? null : (
        <Time at={start}>{slot(start)}</Time>
      )}
    </span>
  );
}

/** A dispatcher can send it as it stands: it targets the current revision and nothing is under way. */
const ready = (order: Row) =>
  order.state === "pending" &&
  !order.changed &&
  (!order.receipt || order.receipt.state === "stopped");

const wait = (seconds: number) => new Promise((done) => setTimeout(done, seconds * 1000));

/** Authorize one dispatch and wait out a busy service. Returns why it did not happen. */
async function send(order: Row): Promise<string | null> {
  for (let tries = 1; ; tries++) {
    try {
      await data(
        api.POST("/orders/{id}/dispatches", {
          params: { path: { id: Number(order.id) } },
          body: { after: order.receipt?.number ?? 0 },
        }),
      );
      return null;
    } catch (error) {
      if (!(error instanceof DeskError)) return String(error);
      // The same decision again is safe: the service answers with the receipt it already has.
      if (tries < 4 && (error.retryAfter || error.status === 0)) {
        await wait(Number(error.retryAfter) || 1);
        continue;
      }
      return error.status === 0 ? t.order.unconfirmed : error.message;
    }
  }
}

interface Sent {
  sent: number;
  left: { id: string; why: string }[];
}

/** Dispatch several orders with one decision. Each gets its own receipt, and what failed is named. */
function Bulk({
  rows,
  chosen,
  choose,
  onSent,
}: {
  rows: Row[];
  chosen: ReadonlySet<string>;
  choose: (ids: string[]) => void;
  onSent: (result: Sent) => void;
}) {
  const client = useQueryClient();
  const { run, pending } = useAction();
  const picked = rows.filter((order) => chosen.has(order.id));
  const dispatch = () =>
    run(async () => {
      const queue = [...picked];
      const result: Sent = { sent: 0, left: [] };
      const work = async () => {
        for (let order = queue.shift(); order; order = queue.shift()) {
          const why = await send(order);
          if (why === null) result.sent++;
          else result.left.push({ id: order.id, why });
        }
      };
      await Promise.all([work(), work(), work(), work()]);
      choose(result.left.map(({ id }) => id));
      onSent(result);
      await client.invalidateQueries();
    });
  return (
    <div className="mb-2 flex flex-wrap items-center gap-2">
      {picked.length ? (
        <Ask
          action={t.orders.dispatchMany(picked.length)}
          question={t.orders.askMany(picked.length)}
          confirm={t.order.confirm}
          pending={pending}
          onConfirm={dispatch}
        >
          <p className="mb-3">{t.orders.askManyDetail}</p>
          <ul className="grid max-h-[40vh] gap-1 overflow-y-auto">
            {picked.map((order) => (
              <li key={order.id} className="flex flex-wrap items-baseline gap-x-2">
                <span className="num font-semibold">#{order.id}</span>
                {t.kinds[order.kind]} · {order.name}
                <Asks order={order} />
              </li>
            ))}
          </ul>
        </Ask>
      ) : null}
      {picked.length < rows.length ? (
        <Button onPress={() => choose(rows.map((order) => order.id))}>
          {t.orders.selectAll(rows.length)}
        </Button>
      ) : null}
      {picked.length ? (
        <Button look="quiet" onPress={() => choose([])}>
          {t.orders.selectNone}
        </Button>
      ) : null}
    </div>
  );
}

const outcome = (order: { state: string; changed: boolean }) =>
  order.state === "pending" && order.changed ? "changed" : order.state;

/** The orders of the view an order was opened from, beside it. */
export function OrdersPane({ current, query }: { current: string; query: URLSearchParams }) {
  const list = new URLSearchParams(query);
  list.delete("receipts_before");
  const page = useOrders(list);
  if (!page.data?.orders.length) return null;
  return (
    <ListPane
      label={t.orders.pane}
      rows={page.data.orders.map((order) => ({
        key: order.id,
        href: link(`order/${order.id}`, list),
        current: order.id === current,
        content: (
          <>
            <span className="flex justify-between gap-2">
              <span className="num font-semibold">#{order.id}</span>
              <State state={outcome(order)} />
            </span>
            <span className="text-callout text-text-2">
              {t.kinds[order.kind]} · {order.name}
            </span>
          </>
        ),
      }))}
    />
  );
}

export function Orders({ query }: { query: URLSearchParams }) {
  const user = useUser();
  const page = useOrders(query);
  const { run } = useAction();
  const gateway = gatewayReturn(query);
  const unset = { before: null, after: null };
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [result, setResult] = useState<Sent | null>(null);
  const sendable =
    user.writable && query.get("state") === "pending"
      ? (page.data?.orders ?? []).filter(ready)
      : [];

  const lookup = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    run(() => {
      const typed = String(form.get("query") ?? "").trim();
      if (/^#[1-9]\d*$/.test(typed)) return go(link(`order/${typed.slice(1)}`, query));
      const recipient = /^[a-fA-F0-9]{18}$/.test(typed) ? typed.toLowerCase() : "";
      go(
        link("orders", query, {
          recipient,
          search: recipient ? null : typed,
          kind: String(form.get("kind") ?? ""),
          dispatch_state: String(form.get("dispatch_state") ?? ""),
          pin: recipient === (query.get("recipient") ?? "") ? query.get("pin") : null,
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
      {gateway ? (
        <Onward back href={gateway}>
          {t.gateway.details}
        </Onward>
      ) : null}
      <Title
        detail={t.orders.detail}
        action={
          user.writable ? (
            <ActionLink
              look="primary"
              href={link(
                "new",
                {},
                {
                  recipient: query.get("recipient"),
                  from: query.size ? link("orders", query).slice(1) : null,
                },
              )}
            >
              {t.orders.create}
            </ActionLink>
          ) : null
        }
      >
        {t.orders.title}
      </Title>
      <nav aria-label={t.orders.byState} className="tabs mb-4 flex flex-wrap gap-1">
        {Object.entries({ "": t.orders.all, ...t.states }).map(([state, name]) => (
          <a
            key={state}
            href={link("orders", query, {
              state,
              dispatch_state: null,
              recent: null,
              in_force: null,
              ...unset,
            })}
            aria-current={state === current ? "page" : undefined}
            className="inline-flex min-h-7 items-center rounded-control px-2.5 text-text-2 no-underline hover:bg-fill hover:no-underline aria-[current=page]:bg-fill-strong aria-[current=page]:font-semibold aria-[current=page]:text-text"
          >
            {name}
          </a>
        ))}
      </nav>
      <Panel>
        <form className="mb-3 flex flex-wrap items-end gap-3" onSubmit={lookup}>
          <Field
            search
            label={t.orders.query}
            name="query"
            placeholder={t.orders.queryHint}
            maxLength={256}
            defaultValue={query.get("recipient") ?? query.get("search") ?? ""}
          />
          <Choice
            label={t.orders.kind}
            name="kind"
            value={query.get("kind") ?? ""}
            options={[["", t.orders.allKinds], ...Object.entries(t.kinds)]}
          />
          <Choice
            label={t.orders.dispatch}
            name="dispatch_state"
            value={query.get("dispatch_state") ?? ""}
            options={[["", t.orders.allDispatches], ...Object.entries(t.dispatchStates)]}
          />
          <Button type="submit">{t.orders.find}</Button>
          {query.has("recipient") || query.has("search") ? (
            <ActionLink
              look="quiet"
              href={link("orders", query, { recipient: null, search: null, pin: null, ...unset })}
            >
              {t.orders.clearQuery}
            </ActionLink>
          ) : null}
        </form>
        {query.has("recipient") && !query.has("pin") ? (
          <Disclosure summary={t.orders.byCertificate}>
            <form className="flex flex-wrap items-end gap-3" onSubmit={fingerprint}>
              <Field
                label={t.orders.fingerprint}
                name="pin"
                required
                pattern="[0-9a-fA-F]{64}"
                minLength={64}
                maxLength={64}
              />
              <Button type="submit">{t.orders.applyFingerprint}</Button>
            </form>
          </Disclosure>
        ) : null}
        {query.has("pin") ? (
          <p className="mb-3">
            {t.orders.certificate} <Hex>{query.get("pin") ?? ""}</Hex> ·{" "}
            <a href={link("orders", query, { pin: null, ...unset })}>{t.orders.clearCertificate}</a>
          </p>
        ) : null}
        {page.data ? (
          <>
            {result ? (
              <div role="status" className="mb-3">
                {result.sent ? (
                  <Note tone="done">{t.orders.dispatchedMany(result.sent)}</Note>
                ) : null}
                {result.left.length ? (
                  <>
                    <Note tone="critical">{t.orders.leftMany(result.left.length)}</Note>
                    <ul className="mt-2 grid gap-1">
                      {result.left.map(({ id, why }) => (
                        <li key={id}>
                          {orderLink(id, query)} {why}
                        </li>
                      ))}
                    </ul>
                  </>
                ) : null}
              </div>
            ) : null}
            {sendable.length ? (
              <Bulk
                rows={sendable}
                chosen={chosen}
                choose={(ids) => setChosen(new Set(ids))}
                onSent={setResult}
              />
            ) : null}
            <Table
              headers={t.orders.columns}
              empty={t.orders.empty}
              rows={page.data.orders.map((order) => ({
                key: order.id,
                cells: [
                  <span key="o" className="flex items-center gap-2">
                    {sendable.includes(order) ? (
                      <input
                        type="checkbox"
                        aria-label={t.orders.select(order.id)}
                        checked={chosen.has(order.id)}
                        onChange={(event) => {
                          const next = new Set(chosen);
                          if (event.target.checked) next.add(order.id);
                          else next.delete(order.id);
                          setChosen(next);
                        }}
                        className="size-4"
                      />
                    ) : null}
                    {orderLink(order.id, query)}
                  </span>,
                  <span key="k" className="flex flex-col">
                    {t.kinds[order.kind]}
                    <Asks order={order} />
                  </span>,
                  <State key="s" state={outcome(order)} />,
                  order.receipt ? <State key="r" state={order.receipt.state} /> : t.view.none,
                  <span key="g" className="flex flex-col">
                    {order.name}
                    <span className="num text-callout text-text-2">
                      {order.recipient} · {t.view.revision(order.revision)}
                    </span>
                  </span>,
                  <Time key="p" at={order.created_at} />,
                ],
              }))}
            />
            <Pages
              first={
                (query.has("before") || query.has("after")) && link("orders", query, { ...unset })
              }
              previous={
                page.data.previous && [
                  link("orders", query, { before: null, after: page.data.previous }),
                  t.orders.newer,
                ]
              }
              next={
                page.data.next && [
                  link("orders", query, { after: null, before: page.data.next }),
                  t.orders.older,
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
