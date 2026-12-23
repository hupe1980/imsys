import { type FormEvent, useEffect, useRef } from "react";
import { useAction, useFeedback } from "../feedback";
import { useSession } from "../session";
import { Button, Field, Panel, Title } from "../ui";
import { t } from "../words";

export function SignIn() {
  const { mode, message, signIn } = useSession();
  const { warn, clear } = useFeedback();
  const { run, pending } = useAction();
  const form = useRef<HTMLFormElement>(null);
  const hash = window.location.hash;
  const denied = mode === "organization" && hash === "#access-denied";
  const failed = mode === "organization" && hash === "#sign-in-failed";

  useEffect(() => {
    if (message) warn(Error(message));
    else clear();
    form.current?.querySelector<HTMLElement>("input, button")?.focus();
  }, [message, warn, clear]);

  if (mode === "credential") {
    const submit = (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      signIn(String(new FormData(event.currentTarget).get("credential") ?? ""));
    };
    return (
      <>
        <Title>{t.signIn.title}</Title>
        <Panel>
          <form ref={form} className="flex max-w-md flex-col items-start gap-4" onSubmit={submit}>
            <Field
              label={t.signIn.credential}
              name="credential"
              type="password"
              autoComplete="off"
              required
            />
            <p className="text-text-2">
              {t.signIn.issued} <code>gwad grant</code>.
            </p>
            <Button type="submit" look="primary">
              {t.signIn.submit}
            </Button>
          </form>
        </Panel>
      </>
    );
  }

  const organization = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    run(async () => {
      const destination = failed ? "#orders" : window.location.hash || "#orders";
      const begin = (target: string) =>
        fetch("/auth/login", {
          method: "POST",
          cache: "no-store",
          headers: { Accept: "application/json" },
          body: new URLSearchParams({ return_to: target }),
        });
      let response = await begin(destination);
      // An expired session on a transient form or an obsolete bookmark returns to the orders.
      if (response.status === 400 && destination !== "#orders") response = await begin("#orders");
      if (!response.ok) throw Error(response.status === 429 ? t.signIn.tooMany : t.signIn.down);
      const { authorization_url } = (await response.json()) as { authorization_url: string };
      window.location.assign(authorization_url);
    });
  };
  const [heading, detail] = denied
    ? [t.signIn.denied, t.signIn.deniedDetail]
    : failed
      ? [t.signIn.failed, t.signIn.failedDetail]
      : [t.signIn.title, t.signIn.organizationDetail];
  return (
    <>
      <Title detail={detail}>{heading}</Title>
      {denied ? (
        <a href="#orders">{t.signIn.back}</a>
      ) : (
        <form ref={form} onSubmit={organization}>
          <Button type="submit" look="primary" pending={pending}>
            {failed ? t.signIn.again : t.signIn.organization}
          </Button>
        </form>
      )}
    </>
  );
}
