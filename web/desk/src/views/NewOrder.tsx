import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { ComboBox, Input, Label, ListBox, ListBoxItem, Popover } from "react-aria-components";
import { api, data, draftReference, type Schemas } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { fromUtcInput, slot, utcInput } from "../format";
import { gatewayReturn, go, link } from "../route";
import {
  Button,
  Choice,
  Field,
  fieldClass,
  Loading,
  labelClass,
  Note,
  Onward,
  Panel,
  Title,
} from "../ui";
import { t } from "../words";
import { takesOrders } from "./Gateways";
import { Unavailable } from "./Unavailable";

/** The kinds this form places; each explains itself in `t.newOrder.explain`. */
type Kind = keyof typeof t.newOrder.explain;
const isKind = (kind: string | null): kind is Kind => kind !== null && kind in t.newOrder.explain;

export function ReadOnly() {
  return (
    <>
      <Onward back href="#orders">
        {t.orders.title}
      </Onward>
      <Title detail={t.newOrder.readOnlyDetail}>{t.newOrder.readOnly}</Title>
    </>
  );
}

/** The first second of the quarter-hour that contains now. */
const currentSlot = () => Math.floor(Date.now() / 900_000) * 900;

function limitOf(form: FormData): Schemas["NewLimit"] {
  const number = (name: string) => Number(form.get(name));
  return {
    direction: form.get("direction") as Schemas["NewLimit"]["direction"],
    test: form.has("test"),
    ...(form.get("action") === "cap" && {
      max_power_watts: number("watts"),
      duration_seconds: number("minutes") * 60,
    }),
  };
}

function LimitFields() {
  const [lift, setLift] = useState(false);
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-end gap-3">
        <Choice
          label={t.order.limits.direction}
          name="direction"
          options={Object.entries(t.order.limits.directions)}
        />
        <label className={`${labelClass} flex-[1_1_10rem] sm:flex-none`}>
          {t.newOrder.action}
          <select
            name="action"
            aria-label={t.newOrder.action}
            value={lift ? "lift" : "cap"}
            onChange={(event) => setLift(event.target.value === "lift")}
            className={fieldClass}
          >
            <option value="cap">{t.newOrder.cap}</option>
            <option value="lift">{t.order.limits.lifted}</option>
          </select>
        </label>
        {lift ? null : (
          <>
            <Field
              label={t.newOrder.watts}
              name="watts"
              type="number"
              min={0}
              max={100_000_000}
              defaultValue="4200"
              required
            />
            <Field
              label={t.newOrder.minutes}
              name="minutes"
              type="number"
              min={1}
              max={1440}
              defaultValue="15"
              required
            />
          </>
        )}
      </div>
      <label className="flex items-center gap-2">
        <input type="checkbox" name="test" />
        {t.newOrder.test}
      </label>
    </div>
  );
}

type Target = Schemas["GatewaySummary"] | Schemas["Gateway"];

/** Settles a moment after the last change. */
function useSettled(value: string): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), 200);
    return () => clearTimeout(timer);
  }, [value]);
  return settled;
}

/** Find one gateway of a whole fleet; the service searches, so any size works. */
function GatewayPicker({
  chosen,
  choose,
}: {
  chosen: Target | null;
  choose: (gateway: Target | null) => void;
}) {
  const [text, setText] = useState(chosen?.name ?? "");
  const search = useSettled(text === chosen?.name ? "" : text.trim());
  const found = useQuery({
    queryKey: ["pick-gateway", search],
    queryFn: () => data(api.GET("/gateways", { params: { query: { status: "active", search } } })),
    placeholderData: keepPreviousData,
  });
  const gateways: Target[] = found.data?.gateways ?? [];
  return (
    <ComboBox
      items={gateways}
      inputValue={text}
      onInputChange={(typed) => {
        setText(typed);
        if (chosen && typed !== chosen.name) choose(null);
      }}
      selectedKey={chosen?.recipient ?? null}
      onSelectionChange={(key) => {
        const gateway = gateways.find((g) => g.recipient === key);
        if (!gateway) return;
        choose(gateway);
        setText(gateway.name);
      }}
      disabledKeys={gateways.filter((g) => !takesOrders(g)).map((g) => g.recipient)}
      menuTrigger={chosen ? "input" : "focus"}
      allowsEmptyCollection
      isRequired
      className={labelClass}
    >
      <Label>{t.newOrder.gateway}</Label>
      <Input className={fieldClass} placeholder={t.newOrder.gatewayHint} spellCheck={false} />
      {chosen ? (
        <span className="num text-callout font-normal text-text-2">
          {chosen.recipient} · {t.view.revision(chosen.revision)}
        </span>
      ) : null}
      <Popover className="w-(--trigger-width) rounded-panel border border-separator bg-surface-raised">
        <ListBox
          className="max-h-72 overflow-y-auto p-1.5 outline-none"
          renderEmptyState={() => (
            <p className="p-2 text-text-2">
              {found.isFetching ? t.view.loading : t.newOrder.noGateway}
            </p>
          )}
        >
          {(gateway: Target) => (
            <ListBoxItem
              id={gateway.recipient}
              textValue={gateway.name}
              className="flex min-h-8 cursor-pointer flex-col rounded-control px-2.5 py-1 outline-none data-[disabled]:opacity-50 data-[focused]:bg-fill-strong"
            >
              <span className="font-semibold">{gateway.name}</span>
              <span className="num text-callout text-text-2">
                {gateway.recipient}
                {takesOrders(gateway) ? "" : ` · ${t.gateway.withoutWan(gateway.tr_edition)}`}
              </span>
            </ListBoxItem>
          )}
        </ListBox>
      </Popover>
    </ComboBox>
  );
}

export function NewOrder({ query }: { query: URLSearchParams }) {
  const recipient = query.get("recipient");
  // A fleet's first page tells whether there is a choice at all; the picker searches the rest.
  const options = useQuery({
    queryKey: ["new-order", recipient],
    queryFn: async (): Promise<Target[]> => {
      if (recipient)
        return [await data(api.GET("/gateways/{recipient}", { params: { path: { recipient } } }))];
      return (await data(api.GET("/gateways", { params: { query: { status: "active" } } })))
        .gateways;
    },
  });
  const [picked, setPicked] = useState<Target | null>();
  const { run, pending } = useAction();
  const { announce } = useFeedback();
  const asked = query.get("kind");
  const [kind, setKind] = useState<Kind>(isKind(asked) ? asked : "historic");
  const [first, setFirst] = useState(utcInput(Number(query.get("first")) || 0));
  const origin = query.get("from") ?? "orders";
  const back =
    gatewayReturn(query) || (/^(orders|routes)(\?|$)/.test(origin) ? `#${origin}` : "#orders");
  const backText = back.startsWith("#gateway/")
    ? t.gateway.details
    : back.startsWith("#routes")
      ? t.gateways.title
      : t.orders.title;

  if (options.error) return <Unavailable error={options.error} page="new" />;
  const gateways = options.data;
  const only =
    gateways?.length === 1 && gateways[0] && takesOrders(gateways[0]) ? gateways[0] : null;
  // Nothing is chosen for the person unless there is only one: a wrong gateway is a wrong household.
  const gateway = picked === undefined ? only : picked;
  const start = kind === "historic" ? fromUtcInput(first) : currentSlot();

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    run(async () => {
      if (start === null || start % 900) throw Error(t.newOrder.quarter);
      if (!gateway) throw Error(t.newOrder.chooseGateway);
      // The draft keeps its reference, so a lost response is safe to repeat (REF-3).
      const chosen = gateway.recipient;
      const content =
        kind === "limit" ? { kind, limit: limitOf(form) } : { kind, window_start: start };
      const draft = draftReference(chosen, gateway.revision, kind, JSON.stringify(content));
      const order = await data(
        api.POST("/orders", {
          body: {
            client_reference: draft.reference,
            recipient: chosen,
            revision: gateway.revision,
            ...content,
          },
          params: { header: { "Idempotency-Key": JSON.stringify(draft.reference) } },
        }),
      );
      draft.done();
      const filters = origin.startsWith("orders?")
        ? new URLSearchParams(origin.slice(7))
        : new URLSearchParams(gatewayReturn(query) ? { recipient: chosen, from: origin } : {});
      go(link(`order/${order.id}`, filters));
      announce(t.newOrder.placed(order.id));
    });
  };

  return (
    <div className="max-w-(--page-reading)">
      <Onward back href={back}>
        {backText}
      </Onward>
      <Title detail={t.newOrder.detail}>{t.newOrder.title}</Title>
      <Panel>
        {!gateways ? (
          <Loading />
        ) : gateways.some(takesOrders) || gateways.length > 1 ? (
          <form className="flex flex-col items-stretch gap-4" onSubmit={submit}>
            <GatewayPicker chosen={gateway} choose={setPicked} />
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-1 font-semibold">{t.newOrder.kind}</legend>
              {(Object.keys(t.newOrder.explain) as Kind[]).map((k) => (
                <label
                  key={k}
                  className="flex cursor-pointer items-start gap-3 rounded-control border border-separator px-3 py-2 hover:bg-fill has-[:checked]:border-accent"
                >
                  <input
                    type="radio"
                    name="kind"
                    value={k}
                    checked={kind === k}
                    onChange={() => setKind(k)}
                    className="mt-0.5"
                  />
                  <span className="flex flex-col">
                    <span className="font-semibold">{t.kinds[k]}</span>
                    <span className="text-text-2">{t.newOrder.explain[k]}</span>
                  </span>
                </label>
              ))}
            </fieldset>
            {kind === "historic" ? (
              <div>
                <label className={labelClass}>
                  {t.newOrder.first}
                  <input
                    type="datetime-local"
                    step={900}
                    name="first"
                    required
                    value={first}
                    onChange={(event) => setFirst(event.target.value)}
                    className={fieldClass}
                  />
                </label>
                <p aria-live="polite" className="mt-1 min-h-5 text-callout text-text-2">
                  {start === null ? "" : t.newOrder.window(slot(start), slot(start + 2700))}
                </p>
                <div className="mt-2 flex flex-wrap gap-2">
                  <Button onPress={() => setFirst(utcInput(currentSlot() - 1800))}>
                    {t.newOrder.latest}
                  </Button>
                  <Button onPress={() => setFirst(utcInput(0))}>{t.newOrder.simulator}</Button>
                </div>
              </div>
            ) : null}
            {kind === "limit" ? <LimitFields /> : null}
            <div>
              <Button type="submit" look="primary" pending={pending}>
                {t.newOrder.submit}
              </Button>
            </div>
          </form>
        ) : (
          <>
            <Note>{t.newOrder.none}</Note>
            <p className="mt-3">
              <Onward href="#routes">{t.newOrder.directory}</Onward>
            </p>
          </>
        )}
      </Panel>
    </div>
  );
}
