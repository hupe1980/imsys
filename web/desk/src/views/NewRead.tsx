import { useQuery } from "@tanstack/react-query";
import { type FormEvent, useRef } from "react";
import { api, data, draftReference } from "../api/client";
import { useAction, useFeedback } from "../feedback";
import { fromUtcInput, utcInput } from "../format";
import { gatewayReturn, go, link } from "../route";
import { Back, Button, fieldClass, Panel, Title } from "../ui";
import { Loading, Unavailable } from "./Unavailable";

export function ReadOnly() {
  return (
    <>
      <Back href="#queue">Read queue</Back>
      <Title kicker="GWA" detail="Sign in as a dispatcher to queue a read.">
        Read-only access
      </Title>
    </>
  );
}

export function NewRead({ query }: { query: URLSearchParams }) {
  const recipient = query.get("recipient");
  const options = useQuery({
    queryKey: ["new-read", recipient],
    queryFn: async () =>
      recipient
        ? [
            await data(api.GET("/gateways/{recipient}", { params: { path: { recipient } } })),
          ].filter((gateway) => gateway.active)
        : (await data(api.GET("/gateways", { params: { query: { status: "active" } } }))).gateways,
  });
  const { run, pending } = useAction();
  const { announce } = useFeedback();
  const first = useRef<HTMLInputElement>(null);
  const origin = query.get("from") ?? "queue";
  const back =
    gatewayReturn(query) || (/^(queue|routes)(\?|$)/.test(origin) ? `#${origin}` : "#queue");
  const backText = back.startsWith("#gateway/")
    ? "Gateway details"
    : back.startsWith("#routes")
      ? "Gateway directory"
      : "Read queue";

  if (options.error) return <Unavailable error={options.error} page="new" />;
  const gateways = options.data;

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    run(async () => {
      const chosen = String(form.get("recipient") ?? "");
      const start = fromUtcInput(String(form.get("first") ?? ""));
      if (start === null || start % 900) throw Error("Choose a UTC quarter-hour boundary.");
      const gateway = gateways?.find((g) => g.recipient === chosen);
      if (!gateway) throw Error("Choose a commissioned gateway.");
      // The draft keeps its reference, so a lost response is safe to repeat (REF-3).
      const draft = draftReference(chosen, gateway.revision, start);
      const read = await data(
        api.POST("/reads", {
          body: {
            client_reference: draft.reference,
            recipient: chosen,
            revision: gateway.revision,
            window_start: start,
          },
          params: { header: { "Idempotency-Key": JSON.stringify(draft.reference) } },
        }),
      );
      draft.done();
      const filters = origin.startsWith("queue?")
        ? new URLSearchParams(origin.slice(6))
        : new URLSearchParams(gatewayReturn(query) ? { recipient: chosen, from: origin } : {});
      go(link(`job/${read.id}`, filters));
      announce(`Read #${read.id} queued`);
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
        detail="Request three consecutive quarter-hour slots from one gateway."
      >
        New read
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
              <Button onPress={() => setFirst((Math.floor(Date.now() / 900_000) - 2) * 900)}>
                Latest three UTC slots
              </Button>
              <Button onPress={() => setFirst(0)}>Simulator start</Button>
            </div>
            <div>
              <Button type="submit" tone="primary" pending={pending}>
                Queue read
              </Button>
            </div>
          </form>
        ) : (
          <>
            <p>No active assigned gateway is available for this read.</p>
            <a href="#routes">Open gateway directory</a>
          </>
        )}
      </Panel>
    </>
  );
}
