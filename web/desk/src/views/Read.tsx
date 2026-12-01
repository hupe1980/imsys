import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { api, DeskError, data, type Schemas } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { energy, utc } from "../format";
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
  Note,
  Panel,
  Pill,
  Table,
  Title,
} from "../ui";
import { readLink } from "./Queue";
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
  external_completion: "Another execution completed this read.",
  superseded: "A successor replaced this read. Open the successor to review its target.",
};

function ReceiptFacts({ receipt: r }: { receipt: Receipt }) {
  return (
    <>
      <Facts
        items={[
          ["Dispatch status", <Pill key="s" state={r.state} />],
          ["Authorized by", <Actor key="a" label={r.employee} id={r.employee_id} />],
          ["Reservations", `${r.attempts} of ${r.max_attempts}`],
          ["Accepted", utc(r.accepted_at)],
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
 * nothing changes, paused in a hidden tab. A finished receipt reloads the read.
 */
export function ReceiptPanel({
  read,
  initial,
  aside,
}: {
  read: string;
  initial: Receipt;
  aside?: ReactNode;
}) {
  const client = useQueryClient();
  const { announce } = useFeedback();
  const delay = useRef(1000);
  const last = useRef(initial);
  const [interrupted, setInterrupted] = useState(false);
  const live = useQuery({
    queryKey: ["live-receipt", read, initial.number],
    queryFn: async () => {
      try {
        const r = await data(
          api.GET("/reads/{id}/dispatches/{number}", {
            params: { path: { id: Number(read), number: initial.number } },
          }),
        );
        setInterrupted(false);
        if (r.state !== last.current.state || r.attempts !== last.current.attempts) {
          delay.current = 1000;
          announce(`Receipt #${r.number}: ${dispatchStates[r.state]}`);
          if (!isOpen(r.state)) client.invalidateQueries({ queryKey: ["read", read] });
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
        api.GET("/reads/{id}/dispatches/{number}", {
          params: { path: { id: Number(id), number } },
        }),
      ),
  });
  if (receipt.error) return <Unavailable error={receipt.error} page={`job/${id}`} />;
  if (!receipt.data) return <Loading />;
  return (
    <>
      <Back href={link(`job/${id}`, query)}>{`Read #${id}`}</Back>
      <Title kicker={`GWA / Read #${id}`}>Dispatch authorization</Title>
      <ReceiptPanel read={id} initial={receipt.data} />
    </>
  );
}

function Renewal({
  id,
  read,
  query,
}: {
  id: string;
  read: Schemas["ReadDetail"];
  query: URLSearchParams;
}) {
  const [open, setOpen] = useState(false);
  const { announce } = useFeedback();
  const { run, pending } = useAction();
  const route = useQuery({
    queryKey: ["gateway", read.recipient, null],
    queryFn: () =>
      data(api.GET("/gateways/{recipient}", { params: { path: { recipient: read.recipient } } })),
    enabled: open,
  });
  const replace = (event: FormEvent<HTMLFormElement>, revision: number) => {
    event.preventDefault();
    const reason = String(new FormData(event.currentTarget).get("reason") ?? "");
    run(async () => {
      const successor = await data(
        api.POST("/reads/{id}/supersede", {
          params: { path: { id: Number(id) } },
          body: { reason, revision },
        }),
      );
      go(link(`job/${successor.id}`, query));
      announce("Successor read queued");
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
        ) : !g.active || g.revision === read.revision ? (
          <p>Refresh the read to review its current target.</p>
        ) : (
          <>
            <Note>
              Create a successor for the same window using the active revision. The current read
              will be marked superseded.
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
                  Queue successor read
                </Button>
              </div>
            </form>
          </>
        )}
      </div>
    </details>
  );
}

export function Read({ id, query }: { id: string; query: URLSearchParams }) {
  const user = useUser();
  const { announce } = useFeedback();
  const { run, pending } = useAction();
  const cursor = query.get("receipts_before");
  const read = useQuery({
    queryKey: ["read", id, cursor],
    queryFn: () =>
      data(
        api.GET("/reads/{id}", {
          params: {
            path: { id: Number(id) },
            query: cursor ? { receipts_before: Number(cursor) } : {},
          },
        }),
      ),
  });
  const focusReceipt = useRef(false);
  useEffect(() => {
    if (read.data && focusReceipt.current) {
      focusReceipt.current = false;
      document.getElementById("receipt-heading")?.focus({ preventScroll: true });
    }
  });
  if (read.error) return <Unavailable error={read.error} page={`job/${id}`} />;
  if (!read.data) return <Loading />;
  const j = read.data;
  const queueFilters = new URLSearchParams(query);
  queueFilters.delete("receipts_before");
  const pending_ = j.state === "pending";
  const dispatchable = pending_ && j.active && j.revision === j.current_revision;
  const receiptLink = (number: number) => link(`job/${id}/dispatches/${number}`, query);

  const dispatch = () =>
    run(async () => {
      let receipt: Receipt;
      try {
        receipt = await data(
          api.POST("/reads/{id}/dispatches", {
            params: { path: { id: Number(id) } },
            body: { after: j.receipt?.number ?? 0 },
          }),
        );
      } catch (error) {
        if (error instanceof DeskError) {
          if (error.status === 409) {
            await read.refetch();
            throw error;
          }
          if (error.status === 503 && error.retryAfter) throw error;
          if (error.status === 0 || error.status >= 500)
            throw Error(
              "Dispatch acknowledgment unavailable. Refresh this read to check its receipt. Repeating this reviewed decision is safe.",
            );
        }
        throw error;
      }
      const fresh = await read.refetch();
      if (fresh.data?.receipt?.number !== receipt.number) {
        go(receiptLink(receipt.number));
      } else {
        focusReceipt.current = true;
      }
      announce(`Receipt #${receipt.number} for read #${id}: ${dispatchStates[receipt.state]}`);
    });

  return (
    <>
      <Back href={link("queue", queueFilters)}>Read queue</Back>
      <Title
        kicker="GWA / Read detail"
        detail={j.gateway_name || j.recipient}
        action={<Pill state={pending_ && !dispatchable ? "changed" : j.state} />}
      >
        {`Read #${j.id}`}
      </Title>
      <Panel
        title="Read request"
        aside={
          j.can_dispatch ? (
            <Button tone="primary" pending={pending} onPress={dispatch}>
              {j.receipt ? "Authorize another dispatch" : "Dispatch read"}
            </Button>
          ) : null
        }
      >
        <Facts
          items={[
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
            ["First slot", utc(j.window_start)],
            ["Last slot", utc(j.window_start + 1800)],
            ["Peer SHA-256", <Hex key="p">{j.pin}</Hex>],
            ...((j.predecessor ? [["Previous read", readLink(j.predecessor, query)]] : []) as [
              string,
              ReactNode,
            ][]),
          ]}
        />
        <Actions>
          <a href={link("queue", { state: "pending", recipient: j.recipient, pin: j.pin })}>
            Pending reads for this certificate →
          </a>
        </Actions>
        {pending_ && dispatchable && !j.callback_available ? (
          <Note>Dispatch is paused until the callback listener is available.</Note>
        ) : null}
      </Panel>
      {j.receipt ? (
        <ReceiptPanel
          key={`${j.receipt.number}:${j.receipt.state}:${j.receipt.attempts}`}
          read={id}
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
              <ActionLink tone="quiet" href={link(`job/${id}`, query, { receipts_before: null })}>
                First page
              </ActionLink>
            ) : null}
            {j.receipts_next ? (
              <ActionLink href={link(`job/${id}`, query, { receipts_before: j.receipts_next })}>
                Next page →
              </ActionLink>
            ) : null}
          </Actions>
        </Panel>
      ) : null}
      {pending_ && !dispatchable ? (
        <Panel title={j.active ? "Gateway revision changed" : "Gateway retired"}>
          <p>
            This read targets revision {j.revision}.{" "}
            {j.active
              ? `The active revision is ${j.current_revision}. A dispatcher can review a successor for this window.`
              : "A new read requires an active commissioned revision."}
          </p>
          {j.active && user.writable ? <Renewal id={id} read={j} query={query} /> : null}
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
      {j.erased ? (
        <Panel title="Meter records">
          <Note>
            The readings were erased with the household's installation. The dispatch history above
            stays for the audit trail.
          </Note>
        </Panel>
      ) : j.state === "succeeded" ? (
        <Panel
          title="Meter records"
          aside={<span className="text-sm text-muted">{j.records?.length ?? 0} of 3 slots</span>}
        >
          <Table
            headers={["Reference (UTC)", "Measured (UTC)", "Import (Wh)", "Meter status"]}
            empty="The meter returned no readings in this window."
            rows={(j.records ?? []).map((r) => ({
              key: String(r.reference_utc),
              cells: [
                utc(r.reference_utc),
                utc(r.measured_utc),
                <span key="e" className="font-mono">
                  {energy(r.coefficient, r.scale)}
                </span>,
                r.meter_status ?? "—",
              ],
            }))}
          />
        </Panel>
      ) : null}
      {j.state === "meter_unavailable" ? (
        <Panel title="Meter unavailable">
          <Note>
            The gateway reported that its meter could not be read. Check the LMN connection before
            queuing another read.
          </Note>
          {j.active && user.writable ? (
            <Actions>
              <ActionLink
                href={link("new", { recipient: j.recipient, first: String(j.window_start) })}
              >
                Retry with a new read
              </ActionLink>
            </Actions>
          ) : null}
        </Panel>
      ) : null}
      {j.successor ? (
        <Panel title="Replacement read">
          <Facts
            items={[
              ["Successor", readLink(j.successor, query)],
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
