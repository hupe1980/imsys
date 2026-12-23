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
  Disclosure,
  type Fact,
  Facts,
  Failure,
  Field,
  Loading,
  Note,
  Panel,
  State,
  Table,
  Time,
} from "../ui";
import { t } from "../words";
import { orderLink } from "./Orders";

type Reading = Extract<Schemas["OrderKind"], "state" | "system_log" | "calibration_log">;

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
      const draft = draftReference(recipient, revision, kind, 0);
      const order = await data(
        api.POST("/orders", {
          body: { client_reference: draft.reference, recipient, revision, kind },
          params: { header: { "Idempotency-Key": JSON.stringify(draft.reference) } },
        }),
      );
      draft.done();
      let notice = t.state.dispatched(t.kinds[kind], order.id);
      try {
        await data(
          api.POST("/orders/{id}/dispatches", {
            params: { path: { id: Number(order.id) } },
            body: { after: 0 },
          }),
        );
      } catch (error) {
        // The order exists, and its page offers the dispatch again.
        notice = t.state.placedOnly(order.id, error instanceof Error ? error.message : "");
      }
      go(link(`order/${order.id}`, { recipient, from: `gateway/${recipient}` }));
      announce(notice);
    });
  return (
    <Button {...(primary ? { look: "primary" } : {})} pending={pending} onPress={read}>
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
      announce(t.alarms.closed);
    });
  };
  return (
    <Panel title={t.alarms.title}>
      <Table
        headers={t.alarms.columns}
        empty={t.view.none}
        rows={alarms.map((alarm) => ({
          key: alarm.id,
          cells: [
            <span key="a" className="flex flex-col">
              <strong className="font-semibold">{t.alarms.sources[alarm.source]}</strong>
              {alarm.code ? (
                <span className="text-text-2">{t.alarms.entry(alarm.code, alarm.sequence)}</span>
              ) : null}
            </span>,
            <Time key="t" at={alarm.occurred_at} />,
            alarm.acknowledged_at ? (
              <span key="s" className="flex flex-col items-start">
                <State state="acknowledged" />
                <span className="text-text-2">
                  {t.alarms.by(alarm.acknowledged_by ?? "", instant(alarm.acknowledged_at))}
                </span>
                {alarm.note}
              </span>
            ) : (
              <div key="s">
                <State state="alarm" />
                {user.writable ? (
                  <Disclosure summary={t.alarms.acknowledge}>
                    <form
                      className="flex flex-col items-start gap-3"
                      onSubmit={(event) => acknowledge(event, alarm.id)}
                    >
                      <Field label={t.alarms.done} name="note" required maxLength={256} />
                      <Button type="submit" pending={pending}>
                        {t.alarms.close}
                      </Button>
                    </form>
                  </Disclosure>
                ) : null}
              </div>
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
    <Panel title={t.log.title}>
      <form className="mb-3 flex flex-wrap items-end gap-3" onSubmit={find}>
        <Choice
          label={t.log.log}
          name="log"
          value={view.log}
          options={[
            ["system", t.kinds.system_log],
            ["calibration", t.kinds.calibration_log],
          ]}
        />
        <Field label={t.log.search} name="search" maxLength={256} placeholder={t.log.hint} />
        <Button type="submit">{t.log.submit}</Button>
      </form>
      {page.error ? (
        <Failure error={page.error} retry={() => page.refetch()} />
      ) : !page.data ? (
        <Loading />
      ) : (
        <Table
          headers={t.log.columns}
          empty={view.search ? t.log.noMatch : t.log.empty}
          rows={entries.map((entry, n) => {
            const older = entries[n + 1];
            // The gateway numbers its entries without gaps, so a jump is lost history.
            const missing = !view.search && older ? entry.sequence - older.sequence - 1 : 0;
            return {
              key: String(entry.sequence),
              cells: [
                <span key="n" className="flex flex-col">
                  {entry.sequence}
                  {missing > 0 ? (
                    <span className="text-callout text-critical">{t.log.lost(missing)}</span>
                  ) : null}
                </span>,
                <Time key="t" at={entry.at} />,
                `${entry.code}${entry.repetitions ? ` × ${entry.repetitions}` : ""}`,
                entry.arguments.length ? entry.arguments.join(", ") : t.view.none,
              ],
            };
          })}
        />
      )}
      <Actions>
        {view.before ? (
          <Button look="quiet" onPress={() => setView({ log: view.log, search: view.search })}>
            {t.log.newest}
          </Button>
        ) : null}
        {page.data?.next ? (
          <Button onPress={() => setView({ ...view, before: page.data?.next ?? 0 })}>
            {t.log.older}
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
  orders,
  children,
}: {
  recipient: string;
  revision: number;
  orders: boolean;
  /** What stands between the state and the logs. */
  children: ReactNode;
}) {
  const user = useUser();
  const view = useQuery({
    queryKey: ["gateway-state", recipient],
    queryFn: () =>
      data(api.GET("/gateways/{recipient}/state", { params: { path: { recipient } } })),
  });
  const can = user.writable && orders;
  const { state: s, read_at, last_contact, order, alarms, identification } = view.data ?? {};
  return (
    <>
      {alarms?.length ? <Alarms alarms={alarms} reload={() => view.refetch()} /> : null}
      <Panel
        title={t.state.title}
        aside={
          read_at ? <span className="text-text-2">{t.state.read(instant(read_at))}</span> : null
        }
      >
        {view.error ? (
          <Failure error={view.error} retry={() => view.refetch()} />
        ) : !view.data ? (
          <Loading />
        ) : (
          <Facts
            items={[
              [t.state.identification, identification],
              [
                t.state.lastContact,
                last_contact ? <Time key="l" at={last_contact} /> : t.state.neverAnswered,
              ],
              ...(s ? reported(s, read_at ?? null, order ?? null) : []),
            ]}
          />
        )}
        {view.data && !s ? <Note>{t.state.unread}</Note> : null}
        <Actions>
          {can ? (
            <>
              <Read recipient={recipient} revision={revision} kind="state" primary>
                {t.state.refresh}
              </Read>
              <Read recipient={recipient} revision={revision} kind="system_log">
                {t.state.fetchSystem}
              </Read>
              <Read recipient={recipient} revision={revision} kind="calibration_log">
                {t.state.fetchCalibration}
              </Read>
            </>
          ) : null}
          <ActionLink look="quiet" href={link("orders", { recipient, kind: "state" })}>
            {t.state.earlier}
          </ActionLink>
        </Actions>
      </Panel>
      {children}
      <Log recipient={recipient} />
    </>
  );
}

function reported(
  s: Schemas["ReportedState"],
  read_at: string | null,
  order: string | null,
): Fact[] {
  const { root_certificates: roots, administrator_keys: administrators } = s.security_module;
  return [
    [
      t.state.clock,
      <span key="c" className="flex flex-wrap items-center gap-2">
        <State state={s.clock.synchronized ? "synchronized" : "unsynchronized"} />
        <span className="text-text-2">
          {[
            read_at && t.state.whenRead(drift(s.clock.current_time, read_at)),
            s.clock.last_sync && t.state.lastSync(instant(s.clock.last_sync)),
          ]
            .filter(Boolean)
            .join(", ")}
        </span>
      </span>,
    ],
    [t.state.firmware, `${s.manufacturer} ${s.firmware}`],
    [t.state.update, s.firmware_update],
    [t.state.securityModule, t.state.keys(roots.join(", "), administrators.join(", "))],
    [
      t.state.meters,
      s.meters?.length ? (
        <ul key="m">
          {s.meters.map((meter) => (
            <li key={meter.identification}>
              {meter.identification}{" "}
              <span className="text-text-2">{t.state.seen(instant(meter.last_seen))}</span>
            </li>
          ))}
        </ul>
      ) : s.meters ? (
        t.state.noMeters
      ) : (
        t.state.erased
      ),
    ],
    [t.state.readBy, order ? orderLink(order) : t.view.none],
  ];
}
