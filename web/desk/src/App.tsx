import { useIsFetching, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useCallback, useEffect, useRef } from "react";
import { Icon, STATUS_ICON } from "./design/Icon";
import { useFeedback } from "./feedback";
import { go, parse, useHash } from "./route";
import { type Area, areaOf, Shell } from "./Shell";
import { useSession } from "./session";
import { Title, useRoomForList } from "./ui";
import { Gateway, Gateways, GatewaysPane } from "./views/Gateways";
import { NewOrder, ReadOnly } from "./views/NewOrder";
import { Order, ReceiptView } from "./views/Order";
import { Orders, OrdersPane } from "./views/Orders";
import { SignIn } from "./views/SignIn";
import { Unavailable } from "./views/Unavailable";
import { t, useLang } from "./words";

const RECIPIENT = /^gateway\/([a-f0-9]{18})$/;
const ORDER = /^order\/([1-9]\d*)(?:\/dispatches\/([1-9]\d*))?$/;

function View({ hash }: { hash: string }) {
  const { user } = useSession();
  const { page, query } = parse(hash);
  if (!user) return null;
  if (page === "orders") return <Orders query={query} />;
  if (page === "routes") return <Gateways query={query} />;
  const gateway = RECIPIENT.exec(page);
  if (gateway?.[1]) return <Gateway recipient={gateway[1]} query={query} />;
  if (page === "new") return user.writable ? <NewOrder query={query} /> : <ReadOnly />;
  const order = ORDER.exec(page);
  if (order?.[1])
    return order[2] ? (
      <ReceiptView id={order[1]} number={Number(order[2])} query={query} />
    ) : (
      <Order id={order[1]} query={query} />
    );
  return <Unavailable error={Error(t.view.unknown)} page={page} />;
}

/** The list a detail was opened from, where there is room for both. */
function Pane({ hash }: { hash: string }) {
  const room = useRoomForList();
  const { page, query } = parse(hash);
  const order = ORDER.exec(page)?.[1];
  const recipient = RECIPIENT.exec(page)?.[1];
  if (!room) return null;
  if (order) return <OrdersPane current={order} query={query} />;
  if (recipient) return <GatewaysPane current={recipient} query={query} />;
  return null;
}

export function App() {
  useLang();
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
    document.title = `${main.current?.querySelector("h1")?.textContent || t.desk} · ${t.product}`;
  });

  const refresh = useCallback(() => {
    clear();
    client.invalidateQueries();
  }, [clear, client]);
  const openArea = useCallback(
    (target: Area) => {
      if (window.location.hash !== `#${target}`) return go(`#${target}`);
      refresh();
      main.current?.focus();
    },
    [refresh],
  );

  let content: ReactNode;
  if (!user && error) content = <Unavailable error={error} page={page} />;
  else if (!user) content = <SignIn />;
  else if (!scoped) content = <Title detail={t.shell.unassignedNext}>{t.shell.unassigned}</Title>;
  else content = <View key={hash} hash={hash} />;

  return (
    <Shell
      area={areaOf(page)}
      mode={mode}
      user={user?.employee ?? null}
      scoped={scoped}
      writable={user?.writable ?? false}
      onArea={openArea}
      onSkip={() => main.current?.focus()}
      onRefresh={refresh}
      onSignOut={() => signOut().catch(warn)}
    >
      <div className="flex">
        {user && scoped ? <Pane hash={hash} /> : null}
        <main
          id="main"
          ref={main}
          tabIndex={-1}
          aria-busy={fetching > 0}
          className="mx-auto w-full max-w-6xl min-w-0 flex-1 px-4 py-6 outline-none sm:px-(--page-gutter)"
        >
          {alert ? (
            <div
              role="alert"
              className="mb-4 flex items-start gap-2 rounded-control bg-critical-fill px-3 py-2 text-critical"
            >
              <Icon name={STATUS_ICON.critical} className="mt-px shrink-0" />
              <span className="wrap-anywhere">{alert}</span>
            </div>
          ) : null}
          {content}
        </main>
      </div>
      <div role="status" aria-live="polite" className="fixed right-4 bottom-4 z-40 max-w-sm">
        {notice ? (
          <p className="rounded-panel border border-separator bg-surface-raised px-4 py-3">
            {notice}
          </p>
        ) : null}
      </div>
    </Shell>
  );
}
