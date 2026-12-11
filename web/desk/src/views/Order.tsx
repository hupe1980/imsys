import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { api, DeskError, data, type Schemas } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { utc } from "../format";
import { go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Actions,
  Actor,
  Back,
  Button,
  dispatchStates,
  Facts,
  Field,
  Hex,
  isOpen,
  kinds,
  Note,
  Panel,
  Pill,
  Table,
  Title,
} from "../ui";
import { orderLink } from "./Orders";
import { Loading, Unavailable } from "./Unavailable";

type Receipt = Schemas["Receipt"];

const reasons: Record<string, string> = {
  delivery_unknown: "The previous worker stopped before it could confirm delivery.",
  transport_unavailable:
    "The gateway exchange could not finish. The worker will retry automatically.",
  expired: "The ten-minute dispatch window ended.",
  attempts_exhausted:
    "All three reservations were used. Check gateway reception before another dispatch.",
  authority_changed: "The authorizing employee’s grant or assignment changed.",
  target_changed:
    "The target was unavailable at reservation. Ask the commissioning administrator to verify the gateway revision, callback and certificate bundle.",
  external_completion: "Another execution completed this order.",
  invalid_answer:
    "The gateway’s answer was too large, malformed or from another device. Nothing was stored.",
  superseded: "A successor replaced this order. Open the successor to review its target.",
};

function ReceiptFacts({ receipt: r }: { receipt: Receipt }) {
  return (
    <>
      <Facts
        items={[
          ["Dispatch status", <Pill key="s" state={r.state} />],
          ["Authorized by", <Actor key="a" label={r.employee} id={r.employee_id} />],
          ["Reservations", `${r.attempts} of ${r.max_attempts}`],
          ["Authorized", utc(r.accepted_at)],
          ["Dispatch deadline", utc(r.expires_at)],
          ...((["queued", "retry_wait"].includes(r.state) && r.next_eligible_at != null
            ? [[r.state === "queued" ? "Ready since" : "Next eligible", utc(r.next_eligible_at)]]
            : []) as [string, ReactNode][]),
        ]}
      />
      {r.reason && reasons[r.reason] ? <Note>{reasons[r.reason]}</Note> : null}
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
          announce(`Receipt #${r.number}: ${dispatchStates[r.state]}`);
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
    <Panel>
      <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
        <h2
          id="receipt-heading"
          tabIndex={-1}
          data-number={receipt.number}
          className="text-xl font-semibold"
        >
          Dispatch receipt #{receipt.number}
        </h2>
        {aside}
      </div>
      <ReceiptFacts receipt={receipt} />
      {interrupted ? (
        <p className="mt-3 text-sm text-muted">
          Live updates interrupted. Refresh to check this receipt.
        </p>
      ) : null}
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
  if (!receipt.data) return <Loading />;
  return (
    <>
      <Back href={link(`order/${id}`, query)}>{`Order #${id}`}</Back>
      <Title kicker={`GWA / Order #${id}`}>Dispatch authorization</Title>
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
      announce("Successor order placed");
    });
  };
  const g = route.data;
  return (
    <details onToggle={(event) => setOpen(event.currentTarget.open)} className="mt-4">
      <summary className="cursor-pointer font-medium text-accent">
        Review replacement revision
      </summary>
      <div aria-live="polite" className="mt-3">
        {!open ? null : route.error ? (
          <p>{route.error.message}</p>
        ) : !g ? (
          <p>Checking the current revision…</p>
        ) : !g.active || g.revision === order.revision ? (
          <p>Refresh the order to review its current target.</p>
        ) : (
          <>
            <Note>
              Place a successor for the same order using the active revision. The current order will
              be marked superseded.
            </Note>
            <div className="mt-4">
              <Facts
                items={[
                  ["New revision", g.revision],
                  ["Peer SHA-256", <Hex key="p">{g.pin}</Hex>],
                ]}
              />
            </div>
            <form
              className="mt-4 flex max-w-xl flex-col gap-4"
              onSubmit={(event) => replace(event, g.revision)}
            >
              <Field label="Reason" name="reason" required maxLength={256} />
              <div>
                <Button type="submit" pending={pending}>
                  Place successor order
                </Button>
              </div>
            </form>
          </>
        )}
      </div>
    </details>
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
  if (!order.data) return <Loading />;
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
          if (error.status === 0 || error.status >= 500)
            throw Error(
              "Dispatch acknowledgment unavailable. Refresh this order to check its receipt. Repeating this reviewed decision is safe.",
            );
        }
        throw error;
      }
      const fresh = await order.refetch();
      if (fresh.data?.receipt?.number !== receipt.number) {
        go(receiptLink(receipt.number));
      } else {
        focusReceipt.current = true;
      }
      announce(`Receipt #${receipt.number} for order #${id}: ${dispatchStates[receipt.state]}`);
    });

  return (
    <>
      <Back href={link("orders", listFilters)}>Orders</Back>
      <Title
        kicker={`GWA / ${kinds[j.kind]}`}
        detail={j.gateway_name || j.recipient}
        action={<Pill state={pending_ && !dispatchable ? "changed" : j.state} />}
      >
        {`Order #${j.id}`}
      </Title>
      <Panel
        title="Order"
        aside={
          j.can_dispatch ? (
            <Button tone="primary" pending={pending} onPress={dispatch}>
              {j.receipt ? "Authorize another dispatch" : "Dispatch order"}
            </Button>
          ) : null
        }
      >
        <Facts
          items={[
            ["Kind", kinds[j.kind]],
            ["Requested by", <Actor key="c" label={j.created_by} id={j.created_by_id} />],
            [
              "Recipient",
              <a key="r" href={link(`gateway/${j.recipient}`)}>
                <code>{j.recipient}</code>
              </a>,
            ],
            ...((j.metering_point
              ? [["Metering point", <code key="m">{j.metering_point}</code>]]
              : []) as [string, ReactNode][]),
            ...((j.client_reference
              ? [["Client reference", <code key="x">{j.client_reference}</code>]]
              : []) as [string, ReactNode][]),
            ["Submitted revision", j.revision],
            ...((j.kind === "historic" && j.window_start != null
              ? [
                  ["First slot", utc(j.window_start)],
                  ["Last slot", utc(j.window_start + 1800)],
                ]
              : j.window_start != null
                ? [["Ordered", `UTC day of ${utc(j.window_start).slice(0, 10)}`]]
                : []) as [string, ReactNode][]),
            ["Peer SHA-256", <Hex key="p">{j.pin}</Hex>],
            ...((j.predecessor ? [["Previous order", orderLink(j.predecessor, query)]] : []) as [
              string,
              ReactNode,
            ][]),
          ]}
        />
        <Actions>
          <a href={link("orders", { state: "pending", recipient: j.recipient, pin: j.pin })}>
            Pending orders for this certificate →
          </a>
        </Actions>
        {pending_ && dispatchable && !j.callback_available ? (
          <Note>Dispatch is paused until the callback listener is available.</Note>
        ) : null}
      </Panel>
      {j.erased ? (
        <Panel title="Metering point erased">
          <Note>
            The household's metering point was erased. The dispatch history above stays for the
            audit trail.
          </Note>
        </Panel>
      ) : null}
      {j.state === "accepted" ? (
        <Panel title="Delivery">
          <p>
            The gateway accepted this order and delivers the signed, encrypted values directly to
            its EMT. The GWA never holds them.
          </p>
        </Panel>
      ) : null}
      {j.state === "completed" ? (
        <Panel title="Stored">
          <p>The desk holds what the gateway reported.</p>
          <Actions>
            <ActionLink href={link(`gateway/${j.recipient}`)}>
              {j.kind === "state" ? "Open gateway state" : "Open gateway log"}
            </ActionLink>
          </Actions>
        </Panel>
      ) : null}
      {j.state === "failed" ? (
        <Panel
          title={j.failure === "meter_unavailable" ? "Meter unavailable" : "Gateway refused"}
          aside={
            j.refusal ? (
              <span className="text-sm text-muted">
                Refusal <code>{j.refusal}</code>
              </span>
            ) : null
          }
        >
          <Note>
            {j.failure === "meter_unavailable"
              ? "The gateway could not read its meter. Check the LMN connection before ordering again."
              : j.window_start == null
                ? "The gateway refused to report. The desk keeps what it read before."
                : "The gateway refused this order. Check the gateway's processing profile before ordering again."}
          </Note>
          {j.active && user.writable && j.window_start != null ? (
            <Actions>
              <ActionLink
                href={link("new", {
                  recipient: j.recipient,
                  kind: j.kind,
                  first: String(j.window_start),
                })}
              >
                Place a new order
              </ActionLink>
            </Actions>
          ) : null}
        </Panel>
      ) : null}
      {j.receipt ? (
        <ReceiptPanel
          key={`${j.receipt.number}:${j.receipt.state}:${j.receipt.attempts}`}
          order={id}
          initial={j.receipt}
          aside={<ActionLink href={receiptLink(j.receipt.number)}>Open receipt</ActionLink>}
        />
      ) : null}
      {cursor || j.receipts.length > 1 ? (
        <Panel title="Dispatch history">
          <Table
            headers={["Receipt", "Status at last refresh", "Authorized by", "Accepted"]}
            empty="No receipts on this page."
            rows={j.receipts.map((r) => ({
              key: String(r.number),
              cells: [
                <a key="n" href={receiptLink(r.number)}>{`Receipt #${r.number}`}</a>,
                <Pill key="s" state={r.state} />,
                <Actor key="a" label={r.employee} id={r.employee_id} />,
                utc(r.accepted_at),
              ],
            }))}
          />
          <Actions>
            {cursor ? (
              <ActionLink tone="quiet" href={link(`order/${id}`, query, { receipts_before: null })}>
                First page
              </ActionLink>
            ) : null}
            {j.receipts_next ? (
              <ActionLink href={link(`order/${id}`, query, { receipts_before: j.receipts_next })}>
                Next page →
              </ActionLink>
            ) : null}
          </Actions>
        </Panel>
      ) : null}
      {pending_ && !dispatchable ? (
        <Panel title={j.active ? "Gateway revision changed" : "Gateway retired"}>
          <p>
            This order targets revision {j.revision}.{" "}
            {j.active
              ? `The active revision is ${j.current_revision}. A dispatcher can review a successor.`
              : "A new order requires an active commissioned revision."}
          </p>
          {j.active && user.writable ? <Renewal id={id} order={j} query={query} /> : null}
        </Panel>
      ) : null}
      {j.attempts.length ? (
        <Panel title="Recent reservations">
          <p className="mb-3 text-sm text-muted">
            Each reservation permits one attempt. Delivery can be unknown after an interruption.
          </p>
          <Table
            headers={["Reserved (UTC)", "Employee", "Authorization"]}
            empty=""
            rows={j.attempts.map((a, n) => ({
              key: `${a.utc}:${n}`,
              cells: [
                utc(a.utc),
                <Actor key="e" label={a.employee} id={a.employee_id} />,
                a.receipt ? (
                  <a key="r" href={receiptLink(a.receipt)}>{`Receipt #${a.receipt}`}</a>
                ) : (
                  "Local CLI"
                ),
              ],
            }))}
          />
        </Panel>
      ) : null}
      {j.successor ? (
        <Panel title="Replacement order">
          <Facts
            items={[
              ["Successor", orderLink(j.successor, query)],
              ["New SHA-256", <Hex key="p">{j.replacement_pin ?? ""}</Hex>],
              ["Replaced by", <Actor key="r" label={j.replaced_by ?? ""} id={j.replaced_by_id} />],
              ["Reason", j.reason ?? ""],
            ]}
          />
        </Panel>
      ) : null}
    </>
  );
}
