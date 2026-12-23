import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { api, DeskError, data, type Schemas } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { slot, utcDay, watts } from "../format";
import { go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Actions,
  Actor,
  Ask,
  Button,
  Disclosure,
  type Fact,
  Facts,
  Failure,
  Field,
  Hex,
  isOpen,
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
import { orderLink } from "./Orders";
import { Unavailable } from "./Unavailable";

type Receipt = Schemas["Receipt"];

export function ReceiptFacts({ receipt: r }: { receipt: Receipt }) {
  const reason = r.reason ? t.receipt.reasons[r.reason] : undefined;
  return (
    <>
      <Facts
        items={[
          [t.receipt.status, <State key="s" state={r.state} />],
          [t.receipt.by, <Actor key="a" label={r.employee} id={r.employee_id} />],
          [t.receipt.reservations, t.receipt.of(r.attempts, r.max_attempts)],
          [t.receipt.authorized, <Time key="t" at={r.accepted_at} />],
          [t.receipt.deadline, <Time key="d" at={r.expires_at} />],
          ["queued", "retry_wait"].includes(r.state) &&
            r.next_eligible_at != null && [
              r.state === "queued" ? t.receipt.ready : t.receipt.next,
              <Time key="n" at={r.next_eligible_at} />,
            ],
        ]}
      />
      {reason ? <Note tone={r.state === "stopped" ? "critical" : undefined}>{reason}</Note> : null}
    </>
  );
}

/**
 * A receipt that follows its dispatch: polled from 1 s, doubling to 8 s while
 * nothing changes, paused in a hidden tab. A finished receipt reloads the order.
 */
export function ReceiptPanel({
  order,
  initial,
  aside,
}: {
  order: string;
  initial: Receipt;
  aside?: ReactNode;
}) {
  const client = useQueryClient();
  const { announce } = useFeedback();
  const delay = useRef(1000);
  const last = useRef(initial);
  const [interrupted, setInterrupted] = useState(false);
  const live = useQuery({
    queryKey: ["live-receipt", order, initial.number],
    queryFn: async () => {
      try {
        const r = await data(
          api.GET("/orders/{id}/dispatches/{number}", {
            params: { path: { id: Number(order), number: initial.number } },
          }),
        );
        setInterrupted(false);
        if (r.state !== last.current.state || r.attempts !== last.current.attempts) {
          delay.current = 1000;
          announce(t.receipt.changed(r.number, t.dispatchStates[r.state]));
          if (!isOpen(r.state)) client.invalidateQueries({ queryKey: ["order", order] });
        } else {
          delay.current = Math.min(delay.current * 2, 8000);
        }
        last.current = r;
        return r;
      } catch (error) {
        if (error instanceof DeskError && [403, 404].includes(error.status)) {
          client.invalidateQueries();
        } else {
          setInterrupted(true);
          delay.current = Math.min(delay.current * 2, 8000);
        }
        return last.current;
      }
    },
    initialData: initial,
    staleTime: 1000,
    gcTime: 0,
    refetchInterval: (query) =>
      query.state.data && isOpen(query.state.data.state) ? delay.current : false,
  });
  const receipt = live.data ?? initial;
  return (
    <Panel
      title={
        <h2
          id="receipt-heading"
          tabIndex={-1}
          data-number={receipt.number}
          className="text-title2 font-semibold"
        >
          {t.receipt.heading(receipt.number)}
        </h2>
      }
      aside={aside}
    >
      <ReceiptFacts receipt={receipt} />
      {interrupted ? <Note>{t.receipt.interrupted}</Note> : null}
    </Panel>
  );
}

export function ReceiptView({
  id,
  number,
  query,
}: {
  id: string;
  number: number;
  query: URLSearchParams;
}) {
  const receipt = useQuery({
    queryKey: ["receipt", id, number],
    queryFn: () =>
      data(
        api.GET("/orders/{id}/dispatches/{number}", {
          params: { path: { id: Number(id), number } },
        }),
      ),
  });
  if (receipt.error) return <Unavailable error={receipt.error} page={`order/${id}`} />;
  if (!receipt.data) return <Loading rows={6} />;
  return (
    <>
      <Onward back href={link(`order/${id}`, query)}>
        {t.order.title(id)}
      </Onward>
      <Title>{t.receipt.title}</Title>
      <ReceiptPanel order={id} initial={receipt.data} />
    </>
  );
}

function Renewal({
  id,
  order,
  query,
}: {
  id: string;
  order: Schemas["OrderDetail"];
  query: URLSearchParams;
}) {
  const [open, setOpen] = useState(false);
  const { announce } = useFeedback();
  const { run, pending } = useAction();
  const route = useQuery({
    queryKey: ["gateway", order.recipient, null],
    queryFn: () =>
      data(api.GET("/gateways/{recipient}", { params: { path: { recipient: order.recipient } } })),
    enabled: open,
  });
  const replace = (event: FormEvent<HTMLFormElement>, revision: number) => {
    event.preventDefault();
    const reason = String(new FormData(event.currentTarget).get("reason") ?? "");
    run(async () => {
      const successor = await data(
        api.POST("/orders/{id}/supersede", {
          params: { path: { id: Number(id) } },
          body: { reason, revision },
        }),
      );
      go(link(`order/${successor.id}`, query));
      announce(t.renewal.placed);
    });
  };
  const g = route.data;
  return (
    <Disclosure summary={t.renewal.review} onOpen={setOpen}>
      <div aria-live="polite">
        {!open ? null : route.error ? (
          <Failure error={route.error} retry={() => route.refetch()} />
        ) : !g ? (
          <p>{t.renewal.checking}</p>
        ) : !g.active || g.revision === order.revision ? (
          <p>{t.renewal.stale}</p>
        ) : (
          <>
            <p className="measure mb-3">{t.renewal.explain}</p>
            <Facts
              items={[
                [t.renewal.revision, g.revision],
                [t.order.pin, <Hex key="p">{g.pin}</Hex>],
              ]}
            />
            <form
              className="mt-4 flex max-w-xl flex-col items-start gap-3"
              onSubmit={(event) => replace(event, g.revision)}
            >
              <Field label={t.order.reason} name="reason" required maxLength={256} />
              <Button type="submit" pending={pending}>
                {t.renewal.submit}
              </Button>
            </form>
          </>
        )}
      </div>
    </Disclosure>
  );
}

/** What an order asks for: a limit, three quarter-hours or a day. An order that reads the gateway names nothing. */
function asked(order: Pick<Schemas["Order"], "kind" | "window_start" | "limit">): (Fact | false)[] {
  const { kind, window_start: start, limit } = order;
  if (limit) {
    const { max_power_watts: power, duration_seconds: seconds } = limit;
    return [
      [t.order.limits.direction, t.order.limits.directions[limit.direction]],
      [t.order.limits.power, power == null ? t.order.limits.lifted : watts(power)],
      seconds != null && [t.order.limits.duration, `${seconds / 60}\u00a0min`],
      [t.order.limits.path, t.gateway.paths[limit.control_path]],
      limit.test && [t.order.limits.test, t.order.limits.testing],
    ];
  }
  if (start == null) return [];
  if (kind !== "historic") return [[t.order.ordered, t.order.utcDay(utcDay(start))]];
  return [
    [
      t.order.firstSlot,
      <Time key="f" at={start}>
        {slot(start)}
      </Time>,
    ],
    [
      t.order.lastSlot,
      <Time key="l" at={start + 1800}>
        {slot(start + 1800)}
      </Time>,
    ],
  ];
}

/** What the gateway's log proves about a limit, and whether it still holds. */
function LimitOutcome({
  order: j,
  limit,
  writable,
}: {
  order: Schemas["OrderDetail"];
  limit: Schemas["Limit"];
  writable: boolean;
}) {
  const words = t.order.limits;
  const failed = j.state === "failed";
  const [title, detail] = failed
    ? (words.failures[j.failure ?? ""] ?? [t.states.failed, ""])
    : limit.max_power_watts == null
      ? [words.free, words.freeDetail]
      : limit.ended_at == null
        ? [words.active, words.activeDetail]
        : [words.over, words.overDetail];
  const logged = (at: number, entry: number | null) => (
    <span key="l" className="flex flex-wrap gap-x-2">
      <Time at={at} />
      {entry == null ? null : <span className="text-text-2">{words.entry(entry)}</span>}
    </span>
  );
  return (
    <Panel
      title={title}
      aside={j.refusal ? <span className="text-text-2">{t.order.refusal(j.refusal)}</span> : null}
    >
      <Note tone={failed ? "critical" : "done"}>{detail}</Note>
      <div className="mt-3">
        <Facts
          items={[
            limit.sent_at != null && [words.sent, logged(limit.sent_at, limit.sent_sequence)],
            limit.answered_at != null && [
              failed ? words.declined : words.confirmed,
              logged(limit.answered_at, limit.answered_sequence),
            ],
            limit.ends_at != null &&
              limit.ended_at == null && [words.ends, <Time key="e" at={limit.ends_at} />],
            limit.ended_at != null && [
              words.ended,
              <span key="x" className="flex flex-wrap gap-x-2">
                <Time at={limit.ended_at} />
                {limit.end_reason ? (
                  <span className="text-text-2">{words.ends_by[limit.end_reason]}</span>
                ) : null}
              </span>,
            ],
          ]}
        />
      </div>
      {j.active && writable ? (
        <Actions>
          <ActionLink href={link("new", { recipient: j.recipient, kind: "limit" })}>
            {t.order.reorder}
          </ActionLink>
        </Actions>
      ) : null}
    </Panel>
  );
}

/** What became of the order, and what to do about it. */
export function Outcome({
  order: j,
  writable,
}: {
  order: Schemas["OrderDetail"];
  writable: boolean;
}) {
  if (j.kind === "limit")
    // An erasure takes the limit; the order's facts say so.
    return j.limit && ["completed", "failed"].includes(j.state) ? (
      <LimitOutcome order={j} limit={j.limit} writable={writable} />
    ) : null;
  if (j.state === "accepted")
    return (
      <Panel title={t.order.delivery}>
        <Note tone="done">{t.order.deliveryDetail}</Note>
      </Panel>
    );
  if (j.state === "completed")
    return (
      <Panel title={t.order.stored}>
        <Note tone="done">{t.order.storedDetail}</Note>
        <Actions>
          <ActionLink href={link(`gateway/${j.recipient}`)}>
            {j.kind === "state" ? t.order.openState : t.order.openLog}
          </ActionLink>
        </Actions>
      </Panel>
    );
  if (j.state !== "failed") return null;
  const meter = j.failure === "meter_unavailable";
  return (
    <Panel
      title={meter ? t.order.meterUnavailable : t.order.refused}
      aside={j.refusal ? <span className="text-text-2">{t.order.refusal(j.refusal)}</span> : null}
    >
      <Note tone="critical">
        {meter
          ? t.order.meterUnavailableDetail
          : j.window_start == null
            ? t.order.refusedRead
            : t.order.refusedDelivery}
      </Note>
      {j.active && writable && j.window_start != null ? (
        <Actions>
          <ActionLink
            href={link("new", {
              recipient: j.recipient,
              kind: j.kind,
              first: String(j.window_start),
            })}
          >
            {t.order.reorder}
          </ActionLink>
        </Actions>
      ) : null}
    </Panel>
  );
}

export function Order({ id, query }: { id: string; query: URLSearchParams }) {
  const user = useUser();
  const { announce } = useFeedback();
  const { run, pending } = useAction();
  const cursor = query.get("receipts_before");
  const order = useQuery({
    queryKey: ["order", id, cursor],
    queryFn: () =>
      data(
        api.GET("/orders/{id}", {
          params: {
            path: { id: Number(id) },
            query: cursor ? { receipts_before: Number(cursor) } : {},
          },
        }),
      ),
  });
  const focusReceipt = useRef(false);
  useEffect(() => {
    if (order.data && focusReceipt.current) {
      focusReceipt.current = false;
      document.getElementById("receipt-heading")?.focus({ preventScroll: true });
    }
  });
  if (order.error) return <Unavailable error={order.error} page={`order/${id}`} />;
  if (!order.data) return <Loading rows={8} />;
  const j = order.data;
  const listFilters = new URLSearchParams(query);
  listFilters.delete("receipts_before");
  const pending_ = j.state === "pending";
  const dispatchable = pending_ && j.active && j.revision === j.current_revision;
  const receiptLink = (number: number) => link(`order/${id}/dispatches/${number}`, query);

  const dispatch = () =>
    run(async () => {
      let receipt: Receipt;
      try {
        receipt = await data(
          api.POST("/orders/{id}/dispatches", {
            params: { path: { id: Number(id) } },
            body: { after: j.receipt?.number ?? 0 },
          }),
        );
      } catch (error) {
        if (error instanceof DeskError) {
          if (error.status === 409) {
            await order.refetch();
            throw error;
          }
          if (error.status === 503 && error.retryAfter) throw error;
          if (error.status === 0 || error.status >= 500) throw Error(t.order.unconfirmed);
        }
        throw error;
      }
      const fresh = await order.refetch();
      if (fresh.data?.receipt?.number !== receipt.number) {
        go(receiptLink(receipt.number));
      } else {
        focusReceipt.current = true;
      }
      announce(t.order.dispatched(receipt.number, id, t.dispatchStates[receipt.state]));
    });

  return (
    <>
      <Onward back href={link("orders", listFilters)}>
        {t.orders.title}
      </Onward>
      <Title
        detail={
          <span className="flex flex-wrap items-center gap-2">
            <State state={pending_ && !dispatchable ? "changed" : j.state} />
            {t.kinds[j.kind]} · {j.gateway_name || j.recipient}
          </span>
        }
        action={
          j.can_dispatch ? (
            <Ask
              action={j.receipt ? t.order.dispatchAgain : t.order.dispatch}
              question={t.order.ask(j.id)}
              confirm={t.order.confirm}
              pending={pending}
              onConfirm={dispatch}
            >
              <p className="mb-3">{t.order.askDetail}</p>
              <Facts
                items={[
                  [t.order.kind, t.kinds[j.kind]],
                  [t.order.gateway, j.gateway_name || j.recipient],
                  [t.order.recipient, j.recipient],
                  ...asked(j),
                ]}
              />
            </Ask>
          ) : null
        }
      >
        {t.order.title(j.id)}
      </Title>
      {pending_ && dispatchable && !j.callback_available ? (
        <div className="mb-4">
          <Note tone="info">{t.order.paused}</Note>
        </div>
      ) : null}
      {pending_ && !dispatchable ? (
        <Panel title={j.active ? t.order.changedTitle : t.order.retiredTitle}>
          <p className="measure">
            {t.order.targets(j.revision)}{" "}
            {j.active ? t.order.changedDetail(j.current_revision) : t.order.retiredDetail}
          </p>
          {j.active && user.writable ? <Renewal id={id} order={j} query={query} /> : null}
        </Panel>
      ) : null}
      <Outcome order={j} writable={user.writable} />
      {j.successor ? (
        <Panel title={t.order.replacement}>
          <Facts
            items={[
              [t.order.successor, orderLink(j.successor, query)],
              [t.order.newPin, <Hex key="p">{j.replacement_pin ?? ""}</Hex>],
              [
                t.order.replacedBy,
                <Actor key="r" label={j.replaced_by ?? ""} id={j.replaced_by_id} />,
              ],
              [t.order.reason, j.reason ?? ""],
            ]}
          />
        </Panel>
      ) : null}
      <Panel title={t.order.facts}>
        <Facts
          items={[
            [t.order.kind, t.kinds[j.kind]],
            [t.order.placed, <Time key="p" at={j.created_at} />],
            [t.order.requestedBy, <Actor key="c" label={j.created_by} id={j.created_by_id} />],
            [
              t.order.recipient,
              <a key="r" href={link(`gateway/${j.recipient}`)}>
                {j.recipient}
              </a>,
            ],
            !!j.metering_point && [t.order.meteringPoint, j.metering_point],
            !!j.client_reference && [t.order.reference, j.client_reference],
            [t.order.revision, j.revision],
            ...asked(j),
            [t.order.pin, <Hex key="p">{j.pin}</Hex>],
            !!j.predecessor && [t.order.predecessor, orderLink(j.predecessor, query)],
          ]}
        />
        <p className="mt-3">
          <Onward href={link("orders", { state: "pending", recipient: j.recipient, pin: j.pin })}>
            {t.order.samePin}
          </Onward>
        </p>
        {j.erased ? (
          <Note>
            <strong className="font-semibold">{t.order.erased}.</strong> {t.order.erasedDetail}
          </Note>
        ) : null}
      </Panel>
      {j.receipt ? (
        <ReceiptPanel
          key={`${j.receipt.number}:${j.receipt.state}:${j.receipt.attempts}`}
          order={id}
          initial={j.receipt}
          aside={<ActionLink href={receiptLink(j.receipt.number)}>{t.receipt.open}</ActionLink>}
        />
      ) : null}
      {cursor || j.receipts.length > 1 ? (
        <Panel title={t.order.history}>
          <Table
            headers={t.order.historyColumns}
            empty={t.order.historyEmpty}
            rows={j.receipts.map((r) => ({
              key: String(r.number),
              cells: [
                <a key="n" href={receiptLink(r.number)}>
                  {t.order.receiptLink(r.number)}
                </a>,
                <State key="s" state={r.state} />,
                <Actor key="a" label={r.employee} id={r.employee_id} />,
                <Time key="t" at={r.accepted_at} />,
              ],
            }))}
          />
          <Pages
            first={!!cursor && link(`order/${id}`, query, { receipts_before: null })}
            next={
              j.receipts_next && [
                link(`order/${id}`, query, { receipts_before: j.receipts_next }),
                t.view.nextPage,
              ]
            }
          />
        </Panel>
      ) : null}
      {j.attempts.length ? (
        <Panel title={t.order.reservations}>
          <p className="mb-2 text-text-2">{t.order.reservationsDetail}</p>
          <Table
            headers={t.order.reservationColumns}
            empty={t.view.none}
            rows={j.attempts.map((a, n) => ({
              key: `${a.utc}:${n}`,
              cells: [
                <Time key="t" at={a.utc} />,
                <Actor key="e" label={a.employee} id={a.employee_id} />,
                a.receipt ? (
                  <a key="r" href={receiptLink(a.receipt)}>
                    {t.order.receiptLink(a.receipt)}
                  </a>
                ) : (
                  t.order.localCli
                ),
              ],
            }))}
          />
        </Panel>
      ) : null}
    </>
  );
}
