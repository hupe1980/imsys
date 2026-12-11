import { useQuery } from "@tanstack/react-query";
import { type FormEvent, useRef, useState } from "react";
import { api, data, draftReference } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { fromUtcInput, utcInput } from "../format";
import { gatewayReturn, go, link } from "../route";
import { Back, Button, fieldClass, kinds, Panel, Title } from "../ui";
import { takesOrders } from "./Gateways";
import { Loading, Unavailable } from "./Unavailable";

type Kind = "historic" | "on_demand";

export function ReadOnly() {
  return (
    <>
      <Back href="#orders">Orders</Back>
      <Title kicker="GWA" detail="Sign in as a dispatcher to place an order.">
        Read-only access
      </Title>
    </>
  );
}

const explain: Record<Kind, string> = {
  historic: "The gateway exports three consecutive quarter-hours from its profile history.",
  on_demand: "The gateway reads its meter now and delivers the current reading.",
};

/** The first second of the quarter-hour that contains now. */
const currentSlot = () => Math.floor(Date.now() / 900_000) * 900;

export function NewOrder({ query }: { query: URLSearchParams }) {
  const recipient = query.get("recipient");
  const options = useQuery({
    queryKey: ["new-order", recipient],
    queryFn: async () =>
      (recipient
        ? [await data(api.GET("/gateways/{recipient}", { params: { path: { recipient } } }))]
        : (await data(api.GET("/gateways", { params: { query: { status: "active" } } }))).gateways
      ).filter(takesOrders),
  });
  const { run, pending } = useAction();
  const { announce } = useFeedback();
  const first = useRef<HTMLInputElement>(null);
  const [kind, setKind] = useState<Kind>(
    query.get("kind") === "on_demand" ? "on_demand" : "historic",
  );
  const origin = query.get("from") ?? "orders";
  const back =
    gatewayReturn(query) || (/^(orders|routes)(\?|$)/.test(origin) ? `#${origin}` : "#orders");
  const backText = back.startsWith("#gateway/")
    ? "Gateway details"
    : back.startsWith("#routes")
      ? "Gateway directory"
      : "Orders";

  if (options.error) return <Unavailable error={options.error} page="new" />;
  const gateways = options.data;

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    run(async () => {
      const chosen = String(form.get("recipient") ?? "");
      const start =
        kind === "on_demand" ? currentSlot() : fromUtcInput(String(form.get("first") ?? ""));
      if (start === null || start % 900) throw Error("Choose a UTC quarter-hour boundary.");
      const gateway = gateways?.find((g) => g.recipient === chosen);
      if (!gateway) throw Error("Choose a commissioned gateway.");
      // The draft keeps its reference, so a lost response is safe to repeat (REF-3).
      const draft = draftReference(chosen, gateway.revision, start, kind);
      const order = await data(
        api.POST("/orders", {
          body: {
            client_reference: draft.reference,
            recipient: chosen,
            revision: gateway.revision,
            kind,
            window_start: start,
          },
          params: { header: { "Idempotency-Key": JSON.stringify(draft.reference) } },
        }),
      );
      draft.done();
      const filters = origin.startsWith("orders?")
        ? new URLSearchParams(origin.slice(7))
        : new URLSearchParams(gatewayReturn(query) ? { recipient: chosen, from: origin } : {});
      go(link(`order/${order.id}`, filters));
      announce(`Order #${order.id} placed`);
    });
  };

  const setFirst = (seconds: number) => {
    if (first.current) first.current.value = utcInput(seconds);
  };

  return (
    <>
      <Back href={back}>{backText}</Back>
      <Title
        kicker="GWA / Dispatch"
        detail="Order a gateway to deliver meter values to its EMT. The values never pass through the GWA."
      >
        New order
      </Title>
      <Panel>
        {!gateways ? (
          <Loading />
        ) : gateways.length ? (
          <form className="flex max-w-xl flex-col gap-5" onSubmit={submit}>
            <label className="flex flex-col gap-1.5 text-sm font-medium">
              <span id="gateway-label">Commissioned gateway</span>
              <select
                aria-labelledby="gateway-label"
                name="recipient"
                defaultValue={recipient ?? undefined}
                className={`${fieldClass} text-base font-normal`}
              >
                {gateways.map((g) => (
                  <option key={g.recipient} value={g.recipient}>
                    {g.name} · {g.recipient} · Rev {g.revision}
                  </option>
                ))}
              </select>
            </label>
            <a href="#routes">Find another gateway →</a>
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-1.5 text-sm font-medium">Order</legend>
              {(Object.keys(explain) as Kind[]).map((k) => (
                <label
                  key={k}
                  className="flex cursor-pointer items-start gap-3 rounded-md border border-line px-4 py-3 has-[:checked]:border-accent has-[:checked]:bg-accent-soft"
                >
                  <input
                    type="radio"
                    name="kind"
                    value={k}
                    checked={kind === k}
                    onChange={() => setKind(k)}
                    className="mt-1 accent-accent"
                  />
                  <span className="flex flex-col">
                    <span className="font-medium">{kinds[k]}</span>
                    <span className="text-sm text-muted">{explain[k]}</span>
                  </span>
                </label>
              ))}
            </fieldset>
            {kind === "historic" ? (
              <>
                <label className="flex flex-col gap-1.5 text-sm font-medium">
                  First quarter-hour (UTC)
                  <input
                    ref={first}
                    type="datetime-local"
                    step={900}
                    name="first"
                    required
                    defaultValue={utcInput(Number(query.get("first")) || 0)}
                    className={`${fieldClass} text-base font-normal`}
                  />
                </label>
                <div className="flex flex-wrap gap-3">
                  <Button onPress={() => setFirst(currentSlot() - 1800)}>
                    Latest three UTC slots
                  </Button>
                  <Button onPress={() => setFirst(0)}>Simulator start</Button>
                </div>
              </>
            ) : null}
            <div>
              <Button type="submit" tone="primary" pending={pending}>
                Place order
              </Button>
            </div>
          </form>
        ) : (
          <>
            <p>
              No assigned gateway can take this order. It needs an active gateway on TR-03109-1
              v2.0.
            </p>
            <a href="#routes">Open gateway directory</a>
          </>
        )}
      </Panel>
    </>
  );
}
