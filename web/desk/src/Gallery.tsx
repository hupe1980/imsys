// Every component in every state on invented data, for the people who build the desk. Vite serves
// it at /dev/gallery; it is not part of the build and asks no service. More contrast follows the
// system's setting; xtask/check-gallery.cjs runs axe over it in every scheme and both languages.
import { type ReactNode, useState } from "react";
import { createRoot } from "react-dom/client";
import type { Schemas } from "./api/client";
import { Icon, STATUS_ICON } from "./design/Icon";
import { Palette } from "./Palette";
import {
  ActionLink,
  Actions,
  Actor,
  Ask,
  Button,
  Choice,
  Disclosure,
  Facts,
  Failure,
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
  type Tone,
} from "./ui";
import { Health } from "./views/Gateways";
import { Outcome, ReceiptFacts } from "./views/Order";
import { choose, lang, speakChosen, t, useLang } from "./words";
import "./gallery.css";

const recipient = "0e5453540000000001";
const pin = "0123456789abcdef".repeat(4);
const at = Date.parse("2026-12-16T08:30:00Z") / 1000;
const here = "/dev/gallery";
const nothing = () => undefined;

const order: Schemas["OrderDetail"] = {
  id: "7",
  state: "accepted",
  recipient,
  pin,
  window_start: at,
  revision: 3,
  erased: false,
  created_at: at,
  created_by: "Ada Beispiel",
  created_by_id: "ada",
  kind: "historic",
  can_dispatch: true,
  callback_available: true,
  receipts: [],
  gateway_name: "Nordstraße 4",
  current_revision: 3,
  active: true,
  attempts: [],
  limit: null,
};
const limit: Schemas["Limit"] = {
  direction: "consumption",
  max_power_watts: 4200,
  duration_seconds: 900,
  test: true,
  control_path: "box",
  sent_at: at,
  sent_sequence: 1880,
  answered_at: at + 1,
  answered_sequence: 1881,
  ends_at: at + 901,
  ended_at: null,
  end_reason: null,
};
const receipt: Schemas["Receipt"] = {
  order: "7",
  number: 2,
  employee: "Ada Beispiel",
  employee_id: "ada",
  state: "retry_wait",
  attempts: 1,
  max_attempts: 3,
  accepted_at: at,
  expires_at: at + 600,
  next_eligible_at: at + 30,
  reason: "transport_unavailable",
  monitor: here,
  order_url: here,
};
const gateway: Schemas["GatewaySummary"] = {
  recipient,
  name: "Nordstraße 4",
  revision: 3,
  active: true,
  tr_edition: "2.0",
  tr_certificate: null,
  certificate_expires: "2099-01-01T00:00:00Z",
  last_contact: "2026-12-16T08:30:00Z",
  clock_synchronized: true,
  firmware: "1.4.2",
  open_alarms: 0,
};
const inDays = (days: number) => new Date(Date.now() + (days + 0.5) * 86_400_000).toISOString();

function Part({ name, children }: { name: string; children: ReactNode }) {
  return (
    <section aria-label={name} className="grid gap-3 border-t border-separator pt-4">
      <h2 className="text-title2 font-semibold">{name}</h2>
      {children}
    </section>
  );
}
const Row = ({ children }: { children: ReactNode }) => (
  <div className="flex flex-wrap items-center gap-3">{children}</div>
);

function Gallery() {
  useLang();
  const [theme, setTheme] = useState("system");
  const paint = (next: string) => {
    if (next === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = next;
    setTheme(next);
  };
  return (
    <main className="mx-auto grid max-w-5xl gap-8 px-4 py-6">
      <Title
        detail="Every part of the desk in every state, on invented data."
        action={
          <>
            <Button onPress={() => choose(lang === "de" ? "en" : "de")}>{t.palette.speak}</Button>
            {["system", "light", "dark"].map((name) => (
              <Button
                key={name}
                look={name === theme ? "primary" : "default"}
                onPress={() => paint(name)}
              >
                {name}
              </Button>
            ))}
          </>
        }
      >
        Component gallery
      </Title>

      <Part name="States">
        <Row>
          {[
            ...Object.keys({ ...t.states, ...t.dispatchStates, ...t.marks }),
            "a_state_this_desk_does_not_know",
          ].map((state) => (
            <State key={state} state={state} />
          ))}
          <Tag tone="soon">{t.gateways.expires(12)}</Tag>
        </Row>
        {(Object.keys(STATUS_ICON) as Tone[]).map((tone) => (
          <Note key={tone} tone={tone}>
            {tone}: the sentence says what happened and what to do next.
          </Note>
        ))}
        <Note>A note without a state stays grey.</Note>
        <Row>
          <Health gateway={gateway} />
          <Health gateway={{ ...gateway, clock_synchronized: null }} />
          <Health gateway={{ ...gateway, clock_synchronized: false, open_alarms: 1 }} />
          <Health gateway={{ ...gateway, certificate_expires: inDays(1) }} />
          <Health gateway={{ ...gateway, certificate_expires: inDays(-3) }} />
        </Row>
      </Part>

      <Part name="Controls">
        <Row>
          <Button look="primary">{t.newOrder.submit}</Button>
          <Button icon="renew">{t.view.retry}</Button>
          <Button look="quiet">{t.shell.signOut}</Button>
          <Button look="quiet" icon="menu" label={t.shell.menu} />
          <Button look="primary" pending>
            {t.newOrder.submit}
          </Button>
          <ActionLink href={here}>{t.gateway.orders}</ActionLink>
          <Ask
            action={t.order.dispatch}
            question={t.order.ask("7")}
            confirm={t.order.confirm}
            pending={false}
            onConfirm={nothing}
          >
            <p className="mb-3">{t.order.askDetail}</p>
            <Facts items={[[t.order.gateway, gateway.name]]} />
          </Ask>
        </Row>
        <Row>
          <Onward back href={here}>
            {t.orders.title}
          </Onward>
          <Onward href={here}>{t.newOrder.directory}</Onward>
        </Row>
        <form className="flex flex-wrap items-end gap-3">
          <Field label={t.orders.query} name="query" placeholder={t.orders.queryHint} />
          <Field label={t.order.reason} name="reason" required defaultValue="Umbau im Keller" />
          <Choice
            label={t.orders.kind}
            name="kind"
            value=""
            options={[["", t.orders.allKinds], ...Object.entries(t.kinds)]}
          />
        </form>
        <Disclosure summary={t.gateway.certificateDetail}>
          <Hex>{pin}</Hex>
        </Disclosure>
        <div className="max-w-lg rounded-panel border border-separator bg-surface-raised">
          <Palette
            commands={[{ id: "orders", name: t.orders.title, hint: "g o", run: nothing }]}
            onClose={nothing}
          />
        </div>
      </Part>

      <Part name="Facts and lists">
        <Panel title={t.order.facts} aside={<ActionLink href={here}>{t.receipt.open}</ActionLink>}>
          <Facts
            items={[
              [t.order.kind, t.kinds.historic],
              [t.order.requestedBy, <Actor key="a" label="Ada Beispiel" id="ada" />],
              [t.order.firstSlot, <Time key="t" at={at} />],
              [t.order.pin, <Hex key="p">{pin}</Hex>],
            ]}
          />
          <Actions>
            <Button>{t.state.fetchSystem}</Button>
          </Actions>
        </Panel>
        <Panel>
          <Table
            headers={t.orders.columns}
            empty={t.orders.empty}
            rows={["7", "6"].map((id) => ({
              key: id,
              cells: [
                <a key="a" href={here}>
                  #{id}
                </a>,
                t.kinds.historic,
                <State key="s" state="accepted" />,
                <State key="d" state="completed" />,
                gateway.name,
                <Time key="t" at={at} />,
              ],
            }))}
          />
          <Pages first={here} previous={[here, t.orders.newer]} next={[here, t.orders.older]} />
        </Panel>
        <div className="h-52 overflow-hidden rounded-panel border border-separator">
          <ListPane
            label={t.orders.pane}
            rows={["7", "6", "5"].map((id) => ({
              key: id,
              href: here,
              current: id === "6",
              content: (
                <span className="flex justify-between">
                  #{id} <State state="pending" />
                </span>
              ),
            }))}
          />
        </div>
      </Part>

      <Part name="Empty, loading, failed">
        <Panel>
          <Table headers={t.orders.columns} empty={t.orders.empty} rows={[]} />
        </Panel>
        <Panel>
          <Loading />
        </Panel>
        <Panel>
          <Failure error={Error(t.errors.unreachable)} retry={nothing} />
        </Panel>
      </Part>

      <Part name="What became of an order">
        <Outcome writable order={order} />
        <Outcome writable order={{ ...order, state: "completed", kind: "state" }} />
        <Outcome
          writable
          order={{ ...order, state: "failed", failure: "refused", refusal: "FNN.16004.1" }}
        />
        <Outcome writable order={{ ...order, state: "failed", failure: "meter_unavailable" }} />
        <Outcome writable order={{ ...order, state: "completed", kind: "limit", limit }} />
        <Outcome
          writable
          order={{
            ...order,
            state: "completed",
            kind: "limit",
            limit: { ...limit, ended_at: at + 60, end_reason: "replaced" },
          }}
        />
        {(["gateway_refused", "device_refused", "unanswered", "undelivered"] as const).map(
          (failure) => (
            <Outcome
              key={failure}
              writable
              order={{ ...order, state: "failed", kind: "limit", failure, limit }}
            />
          ),
        )}
        <Panel title={t.receipt.heading(2)}>
          <ReceiptFacts receipt={receipt} />
        </Panel>
        {Object.entries(t.receipt.reasons).map(([reason, sentence]) => (
          <Note key={reason} tone="critical">
            {sentence}
          </Note>
        ))}
      </Part>

      <p className="text-text-2">
        <Icon name="info" size={12} className="inline" /> More contrast, reduced motion and reduced
        transparency follow the system.
      </p>
    </main>
  );
}

speakChosen();
const root = document.getElementById("root");
if (root) createRoot(root).render(<Gallery />);
