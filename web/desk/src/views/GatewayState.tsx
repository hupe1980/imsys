import { useQuery } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import { api, data, draftReference, type Schemas } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { drift, instant } from "../format";
import { go, link } from "../route";
import { useUser } from "../session";
import {
  ActionLink,
  Actions,
  Button,
  Choice,
  Facts,
  Field,
  kinds,
  Note,
  Panel,
  Pill,
  Table,
} from "../ui";
import { orderLink } from "./Orders";
import { Loading } from "./Unavailable";

type Reading = Extract<Schemas["OrderKind"], "state" | "system_log" | "calibration_log">;

const sources: Record<string, string> = {
  clock: "Clock not synchronized",
  system_log: "System log",
  calibration_log: "Calibration log",
};

/** Place an order that reads the gateway and dispatch it: one decision, one click. */
function Read({
  recipient,
  revision,
  kind,
  primary = false,
  children,
}: {
  recipient: string;
  revision: number;
  kind: Reading;
  primary?: boolean;
  children: string;
}) {
  const { run, pending } = useAction();
  const { announce } = useFeedback();
  const read = () =>
    run(async () => {
      const draft = draftReference(recipient, revision, 0, kind);
      const order = await data(
        api.POST("/orders", {
          body: { client_reference: draft.reference, recipient, revision, kind },
          params: { header: { "Idempotency-Key": JSON.stringify(draft.reference) } },
        }),
      );
      draft.done();
      let notice = `${kinds[kind]} order #${order.id} dispatched`;
      try {
        await data(
          api.POST("/orders/{id}/dispatches", {
            params: { path: { id: Number(order.id) } },
            body: { after: 0 },
          }),
        );
      } catch (error) {
        // The order exists, and its page offers the dispatch again.
        notice = `Order #${order.id} placed, not dispatched. ${error instanceof Error ? error.message : ""}`;
      }
      go(link(`order/${order.id}`, { recipient, from: `gateway/${recipient}` }));
      announce(notice);
    });
  return (
    <Button {...(primary ? { tone: "primary" } : {})} pending={pending} onPress={read}>
      {children}
    </Button>
  );
}

function Alarms({ alarms, reload }: { alarms: Schemas["Alarm"][]; reload: () => void }) {
  const user = useUser();
  const { run, pending } = useAction();
  const { announce } = useFeedback();
  const acknowledge = (event: FormEvent<HTMLFormElement>, id: string) => {
    event.preventDefault();
    const note = String(new FormData(event.currentTarget).get("note") ?? "");
    run(async () => {
      await data(
        api.POST("/alarms/{id}/acknowledge", {
          params: { path: { id: Number(id) } },
          body: { note },
        }),
      );
      reload();
      announce("Alarm acknowledged");
    });
  };
  return (
    <Panel title="Alarms">
      <Table
        headers={["Alarm", "Occurred", "Status"]}
        empty=""
        rows={alarms.map((alarm) => ({
          key: alarm.id,
          cells: [
            <span key="a" className="flex flex-col">
              <strong>{sources[alarm.source]}</strong>
              {alarm.code ? (
                <span className="text-muted">
                  <code>{alarm.code}</code> · entry {alarm.sequence}
                </span>
              ) : null}
            </span>,
            instant(alarm.occurred_at),
            alarm.acknowledged_at ? (
              <span key="s" className="flex flex-col items-start gap-1">
                <Pill state="acknowledged" />
                <span className="text-muted">
                  {alarm.acknowledged_by}, {instant(alarm.acknowledged_at)}
                </span>
                {alarm.note ? <span>{alarm.note}</span> : null}
              </span>
            ) : user.writable ? (
              <details key="s">
                <summary className="cursor-pointer font-medium text-accent">Acknowledge</summary>
                <form
                  className="mt-3 flex flex-col items-start gap-3"
                  onSubmit={(event) => acknowledge(event, alarm.id)}
                >
                  <Field label="What was done" name="note" required maxLength={256} />
                  <Button type="submit" pending={pending}>
                    Close alarm
                  </Button>
                </form>
              </details>
            ) : (
              <Pill key="s" state="alarm" />
            ),
          ],
        }))}
      />
    </Panel>
  );
}

function Log({ recipient }: { recipient: string }) {
  const [view, setView] = useState<{
    log: "system" | "calibration";
    search: string;
    before?: number;
  }>({ log: "system", search: "" });
  const page = useQuery({
    queryKey: ["gateway-log", recipient, view],
    queryFn: () =>
      data(api.GET("/gateways/{recipient}/log", { params: { path: { recipient }, query: view } })),
  });
  const find = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    setView({
      log: form.get("log") === "calibration" ? "calibration" : "system",
      search: String(form.get("search") ?? "").trim(),
    });
  };
  const entries = page.data?.entries ?? [];
  return (
    <Panel title="Logs">
      <form className="mb-4 flex flex-wrap items-end gap-3" onSubmit={find}>
        <Choice
          label="Log"
          name="log"
          value={view.log}
          options={[
            ["system", "System log"],
            ["calibration", "Calibration log"],
          ]}
        />
        <Field
          label="Event code or argument"
          name="search"
          maxLength={256}
          placeholder="For example FNN.16004"
        />
        <Button type="submit">Search log</Button>
      </form>
      {page.error ? (
        <p>{page.error.message}</p>
      ) : !page.data ? (
        <Loading />
      ) : (
        <Table
          headers={["Entry", "Time (UTC)", "Event", "Arguments"]}
          empty={
            view.search
              ? "No entries match this search."
              : "Nothing fetched yet. Fetch the log to fill this view."
          }
          rows={entries.map((entry, n) => {
            const older = entries[n + 1];
            // The gateway numbers its entries without gaps, so a jump is lost history.
            const missing = !view.search && older ? entry.sequence - older.sequence - 1 : 0;
            return {
              key: String(entry.sequence),
              cells: [
                <span key="n" className="flex flex-col">
                  <span className="font-mono">{entry.sequence}</span>
                  {missing > 0 ? (
                    <span className="text-xs text-warn">
                      {missing} older {missing === 1 ? "entry" : "entries"} lost
                    </span>
                  ) : null}
                </span>,
                <span key="t" className="whitespace-nowrap">
                  {instant(entry.at)}
                </span>,
                <span key="c">
                  <code>{entry.code}</code>
                  {entry.repetitions ? ` × ${entry.repetitions}` : ""}
                </span>,
                entry.arguments.length ? entry.arguments.join(", ") : "—",
              ],
            };
          })}
        />
      )}
      <Actions>
        {view.before ? (
          <Button tone="quiet" onPress={() => setView({ log: view.log, search: view.search })}>
            Newest entries
          </Button>
        ) : null}
        {page.data?.next ? (
          <Button onPress={() => setView({ ...view, before: page.data?.next ?? 0 })}>
            Older entries →
          </Button>
        ) : null}
      </Actions>
    </Panel>
  );
}

/** What the gateway last said about itself, with the orders that ask again. */
export function GatewayState({
  recipient,
  revision,
  active,
}: {
  recipient: string;
  revision: number;
  active: boolean;
}) {
  const user = useUser();
  const view = useQuery({
    queryKey: ["gateway-state", recipient],
    queryFn: () =>
      data(api.GET("/gateways/{recipient}/state", { params: { path: { recipient } } })),
  });
  if (view.error) return <Panel title="Gateway state">{view.error.message}</Panel>;
  if (!view.data) return <Loading />;
  const { state: s, read_at, last_contact, order, alarms, identification } = view.data;
  const skew = s && read_at ? drift(s.clock.current_time, read_at) : null;
  const can = user.writable && active;
  return (
    <>
      <Panel
        title="Gateway state"
        aside={read_at ? <span className="text-sm text-muted">Read {instant(read_at)}</span> : null}
      >
        <Facts
          items={[
            ["Identification", <code key="i">{identification}</code>],
            ["Last contact", last_contact ? instant(last_contact) : "Never answered an order"],
            ...((s
              ? [
                  [
                    "Clock",
                    <span key="c" className="flex flex-wrap items-center gap-2">
                      <Pill state={s.clock.synchronized ? "synchronized" : "unsynchronized"} />
                      <span className="text-muted">
                        {skew ? `${skew} when read` : null}
                        {s.clock.last_sync
                          ? `, last synchronized ${instant(s.clock.last_sync)}`
                          : ""}
                      </span>
                    </span>,
                  ],
                  ["Firmware", `${s.manufacturer} ${s.firmware}`],
                  ["Firmware update", s.firmware_update],
                  [
                    "Security module",
                    `Root keys ${s.security_module.root_certificates.join(", ") || "none"}; administrator keys ${s.security_module.administrator_keys.join(", ") || "none"}`,
                  ],
                  [
                    "Visible meters",
                    s.meters?.length ? (
                      <span key="m" className="flex flex-col">
                        {s.meters.map((meter) => (
                          <span key={meter.identification}>
                            <code>{meter.identification}</code>{" "}
                            <span className="text-muted">seen {instant(meter.last_seen)}</span>
                          </span>
                        ))}
                      </span>
                    ) : s.meters ? (
                      "None"
                    ) : (
                      "Erased with the household"
                    ),
                  ],
                  ["Read by order", orderLink(order ?? "")],
                ]
              : []) as [string, ReactNode][]),
          ]}
        />
        {s ? null : <Note>This gateway has not reported its state yet.</Note>}
        <Actions>
          {can ? (
            <>
              <Read recipient={recipient} revision={revision} kind="state" primary>
                Refresh state
              </Read>
              <Read recipient={recipient} revision={revision} kind="system_log">
                Fetch system log
              </Read>
              <Read recipient={recipient} revision={revision} kind="calibration_log">
                Fetch calibration log
              </Read>
            </>
          ) : null}
          <ActionLink tone="quiet" href={link("orders", { recipient, kind: "state" })}>
            Earlier state orders
          </ActionLink>
        </Actions>
      </Panel>
      {alarms.length ? <Alarms alarms={alarms} reload={() => view.refetch()} /> : null}
      <Log recipient={recipient} />
    </>
  );
}
