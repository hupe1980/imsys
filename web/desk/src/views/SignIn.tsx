import { type FormEvent, useEffect, useRef } from "react";
import { useAction, useFeedback } from "../feedback";
import { useSession } from "../session";
import { Button, Field, Panel, Title } from "../ui";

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
        <Title kicker="GWA">Employee sign-in</Title>
        <Panel>
          <form ref={form} className="flex max-w-md flex-col gap-4" onSubmit={submit}>
            <Field
              label="Employee credential"
              name="credential"
              type="password"
              autoComplete="off"
              required
            />
            <p className="text-sm text-muted">
              Your GWA administrator issues the credential with <code>gwad grant</code>.
            </p>
            <div>
              <Button type="submit" tone="primary">
                Sign in
              </Button>
            </div>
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
      if (!response.ok)
        throw Error(
          response.status === 429
            ? "Too many sign-in attempts. Please try again shortly."
            : "Organization sign-in is unavailable. Please try again.",
        );
      const { authorization_url } = (await response.json()) as { authorization_url: string };
      window.location.assign(authorization_url);
    });
  };
  const heading = denied
    ? "Desk access denied"
    : failed
      ? "Sign-in unsuccessful"
      : "Employee sign-in";
  const detail = denied
    ? "Ask your GWA administrator for an employee assignment, or sign in with a different account."
    : failed
      ? "The sign-in attempt could not be completed. Start a new one to continue."
      : "Use your organization account to open the gateway administration desk.";
  return (
    <>
      <Title kicker="GWA" detail={detail}>
        {heading}
      </Title>
      {denied ? (
        <a className="font-semibold" href="#orders">
          Return to sign-in
        </a>
      ) : (
        <form ref={form} onSubmit={organization}>
          <Button type="submit" tone="primary" pending={pending}>
            {failed ? "Try sign-in again" : "Sign in with your organization"}
          </Button>
        </form>
      )}
    </>
  );
}
