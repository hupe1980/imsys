import { useIsFetching, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { useFeedback } from "./feedback";
import { parse, useHash } from "./route";
import { useSession } from "./session";
import { Button } from "./ui";
import { Gateway, Gateways } from "./views/Gateways";
import { NewOrder, ReadOnly } from "./views/NewOrder";
import { Order, ReceiptView } from "./views/Order";
import { Orders } from "./views/Orders";
import { SignIn } from "./views/SignIn";
import { Unavailable } from "./views/Unavailable";

function View({ hash }: { hash: string }) {
  const { user } = useSession();
  const { page, query } = parse(hash);
  if (!user) return null;
  if (page === "orders") return <Orders query={query} />;
  if (page === "routes") return <Gateways query={query} />;
  const gateway = /^gateway\/([a-f0-9]{18})$/.exec(page);
  if (gateway?.[1]) return <Gateway recipient={gateway[1]} query={query} />;
  if (page === "new") return user.writable ? <NewOrder query={query} /> : <ReadOnly />;
  const receipt = /^order\/([1-9]\d*)\/dispatches\/([1-9]\d*)$/.exec(page);
  if (receipt?.[1] && receipt[2])
    return <ReceiptView id={receipt[1]} number={Number(receipt[2])} query={query} />;
  const order = /^order\/([1-9]\d*)$/.exec(page);
  if (order?.[1]) return <Order id={order[1]} query={query} />;
  return <Unavailable error={Error("Unknown desk view.")} page={page} />;
}

const nav = [
  ["orders", "Orders", /^(orders|order\/|new$)/],
  ["routes", "Gateway directory", /^(routes|gateway\/)/],
] as const;

function Mark() {
  return (
    <span
      aria-hidden="true"
      className="flex h-8 w-7 -skew-y-12 items-center justify-center gap-[3px]"
    >
      <i className="h-[65%] w-[5px] bg-lime" />
      <i className="h-[95%] w-[5px] bg-lime" />
      <i className="h-[40%] w-[5px] bg-lime" />
    </span>
  );
}

function Updated() {
  const fetching = useIsFetching();
  const [at, setAt] = useState<Date | null>(null);
  useEffect(() => {
    if (fetching === 0) setAt(new Date());
  }, [fetching]);
  if (!at) return null;
  return (
    <time dateTime={at.toISOString()} className="hidden text-sm text-muted sm:inline">
      Updated {at.toISOString().slice(11, 19)} UTC
    </time>
  );
}

export function App() {
  const hash = useHash();
  const { mode, user, error, signOut } = useSession();
  const { alert, notice, clear, warn } = useFeedback();
  const client = useQueryClient();
  const main = useRef<HTMLElement>(null);
  const { page } = parse(hash);
  const scoped = !user || mode === "credential" || user.has_scope;
  const fetching = useIsFetching();

  // A new view starts without the last one's error and takes the focus.
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs on every route change
  useEffect(() => {
    clear();
    if (user) {
      main.current?.focus({ preventScroll: true });
      window.scrollTo(0, 0);
    }
  }, [hash, user, clear]);

  useEffect(() => {
    document.title = `${main.current?.querySelector("h1")?.textContent || "GWA desk"} · imsys`;
  });

  let content: ReactNode;
  if (!user && error) content = <Unavailable error={error} page={page} />;
  else if (!user) content = <SignIn />;
  else if (!scoped)
    content = (
      <div>
        <h1 className="text-4xl font-semibold">No gateways assigned</h1>
        <p className="mt-2 text-muted">
          Ask your GWA administrator to assign gateways to your account.
        </p>
      </div>
    );
  else content = <View key={hash} hash={hash} />;

  return (
    <div className="min-h-screen md:grid md:grid-cols-[15rem_minmax(0,1fr)]">
      {/* A button: the hash is the route, so a #main link would navigate. */}
      <button
        type="button"
        className="skip sr-only z-50 rounded bg-panel px-4 py-2 text-ink focus:not-sr-only focus:fixed focus:top-3 focus:left-3"
        onClick={() => main.current?.focus()}
      >
        Skip to content
      </button>
      <aside className="flex flex-wrap items-center gap-x-6 gap-y-2 bg-rail px-4 py-3 text-rail-ink md:sticky md:top-0 md:h-screen md:flex-col md:flex-nowrap md:items-stretch md:px-4 md:py-8">
        <div className="flex items-center gap-2.5 px-2 font-display text-xl font-semibold tracking-tight">
          <Mark />
          imsys
        </div>
        <div className="hidden px-2 pt-8 md:block">
          <span className="font-mono text-[0.7rem] font-semibold tracking-widest text-white/60">
            WORKSPACE
          </span>
          <strong className="block text-lg">Gateway administration</strong>
        </div>
        {user && scoped ? (
          <nav aria-label="Desk navigation" className="flex gap-1 md:mt-4 md:flex-col">
            {nav.map(([target, text, active]) => (
              <a
                key={target}
                href={`#${target}`}
                aria-current={active.test(page) ? "page" : undefined}
                onClick={(event) => {
                  if (window.location.hash === `#${target}` && !event.metaKey && !event.ctrlKey) {
                    event.preventDefault();
                    client.invalidateQueries();
                    main.current?.focus();
                  }
                }}
                className="rounded-md px-3 py-2.5 font-medium text-white/80 no-underline hover:bg-white/10 hover:text-white hover:no-underline aria-[current=page]:bg-white/10 aria-[current=page]:text-white aria-[current=page]:shadow-[inset_3px_0_var(--color-lime)]"
              >
                {text}
              </a>
            ))}
          </nav>
        ) : null}
        <div className="ml-auto flex items-center gap-2 text-xs text-white/70 md:mt-auto md:ml-0 md:px-2">
          <span className="size-2 rounded-full bg-lime" />
          {mode === "organization" ? "Workforce desk" : "Loopback connection"}
        </div>
      </aside>
      <div className="min-w-0">
        <header className="flex flex-wrap items-center justify-between gap-3 border-b border-line px-5 py-3 sm:px-8">
          <span className="text-sm font-medium text-muted">
            {user
              ? `${user.employee} · ${user.writable ? "Dispatcher" : "Viewer"}`
              : "Gateway administration"}
          </span>
          {user ? (
            <div className="flex items-center gap-1">
              <Updated />
              <Button
                tone="quiet"
                pending={fetching > 0 && false}
                onPress={() => {
                  clear();
                  client.invalidateQueries();
                }}
              >
                ↻ Refresh
              </Button>
              <Button tone="quiet" onPress={() => signOut().catch(warn)}>
                Sign out
              </Button>
            </div>
          ) : null}
        </header>
        <main
          id="main"
          ref={main}
          tabIndex={-1}
          aria-busy={fetching > 0}
          className="mx-auto max-w-6xl px-5 py-8 outline-none sm:px-8 sm:py-10"
        >
          {alert ? (
            <div
              role="alert"
              className="mb-5 rounded-md border-l-4 border-danger bg-danger-soft px-4 py-3 text-danger"
            >
              {alert}
            </div>
          ) : null}
          {content}
        </main>
      </div>
      <div role="status" aria-live="polite" className="fixed right-4 bottom-4 z-40 max-w-sm">
        {notice ? (
          <p className="rounded-lg bg-rail px-4 py-3 text-sm font-medium text-white shadow-lg">
            {notice}
          </p>
        ) : null}
      </div>
    </div>
  );
}
