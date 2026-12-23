// The frame around every view: the rail (a sheet on narrow screens), the top bar with the place,
// the command palette and the person, and the desk's keys.
import { useIsFetching } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import type { Schemas } from "./api/client";
import { Icon, type IconName } from "./design/Icon";
import { clock, machine } from "./format";
import { type Command, Palette } from "./Palette";
import { amount, QUEUES, type Queue, queueLink, queueOf, useQueues } from "./queues";
import { go, link, parse, useHash } from "./route";
import type { Session } from "./session";
import { Button, Key, Overlay } from "./ui";
import { choose, lang, t } from "./words";

export type Area = "orders" | "routes";
/** Each area with its icon, the letter after `g` and its word. */
const AREAS: [Area, IconName, key: string, word: () => string][] = [
  ["orders", "tray", "o", () => t.shell.orders],
  ["routes", "grid", "v", () => t.shell.gateways],
];

export const areaOf = (page: string): Area | null =>
  /^(orders$|order\/|new$)/.test(page)
    ? "orders"
    : /^(routes$|gateway\/)/.test(page)
      ? "routes"
      : null;

function Rail({
  area,
  mode,
  areas,
  queue,
  counts,
  onQueue,
  onArea,
  onKeys,
}: {
  area: Area | null;
  /** The queue on screen, and how much waits in each. */
  queue: Queue | null;
  counts: Schemas["Queues"] | undefined;
  onQueue: () => void;
  mode: Session["mode"];
  /** The person can open the areas: signed in, with gateways assigned. */
  areas: boolean;
  onArea: (target: Area, event: React.MouseEvent) => void;
  onKeys: () => void;
}) {
  return (
    <div className="flex h-full flex-col gap-4 overflow-y-auto bg-sidebar p-3">
      <p className="flex min-h-7 items-center gap-2 px-2">
        <strong className="text-title3 font-semibold">{t.product}</strong>
        <span className="text-text-2">{t.desk}</span>
      </p>
      {areas ? (
        <nav aria-label={t.shell.areas}>
          <ul className="grid gap-0.5">
            {AREAS.map(([target, icon, key, word]) => (
              <li key={target}>
                <a
                  href={`#${target}`}
                  aria-current={target === area && !queue ? "page" : undefined}
                  aria-keyshortcuts={`g ${key}`}
                  onClick={(event) => onArea(target, event)}
                  className="flex min-h-8 items-center gap-2.5 rounded-control px-2 text-text no-underline hover:bg-fill hover:no-underline aria-[current]:bg-fill-strong aria-[current]:font-semibold"
                >
                  <Icon name={icon} className="shrink-0 text-text-2" />
                  {word()}
                </a>
                <ul className="mb-2 grid gap-0.5">
                  {QUEUES.filter(([, page]) => page === target).map(([name]) => (
                    <li key={name}>
                      <a
                        href={queueLink(name)}
                        aria-current={name === queue ? "page" : undefined}
                        onClick={onQueue}
                        className="flex min-h-7 items-center justify-between gap-2 rounded-control ps-8.5 pe-2 text-callout text-text-2 no-underline hover:bg-fill hover:no-underline aria-[current]:bg-fill-strong aria-[current]:text-text"
                      >
                        {t.queues[name]}{" "}
                        {counts ? (
                          <span
                            className={`num shrink-0 whitespace-nowrap ${counts[name] ? "font-semibold text-text" : "text-text-2"}`}
                          >
                            {amount(counts[name])}
                          </span>
                        ) : null}
                      </a>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </nav>
      ) : null}
      <div className="mt-auto grid justify-items-start gap-1 text-callout text-text-2">
        <button
          type="button"
          onClick={onKeys}
          className="inline-flex min-h-7 items-center gap-2 rounded-control px-2 hover:bg-fill"
        >
          {t.shell.keys} <Key>?</Key>
        </button>
        <fieldset className="flex">
          <legend className="sr-only">{t.shell.language}</legend>
          {(
            [
              ["de", "Deutsch"],
              ["en", "English"],
            ] as const
          ).map(([code, name]) => (
            <button
              key={code}
              type="button"
              lang={code}
              aria-pressed={code === lang}
              onClick={() => choose(code)}
              className="min-h-7 rounded-control px-2 hover:bg-fill aria-pressed:font-semibold aria-pressed:text-text"
            >
              {name}
            </button>
          ))}
        </fieldset>
        <span className="px-2">
          {mode === "organization" ? t.shell.organization : t.shell.loopback}
        </span>
      </div>
    </div>
  );
}

function Keys() {
  const rows: [string[], string][] = [
    [["↑", "↓"], t.keys.move],
    [["↵"], t.keys.open],
    [["Esc"], t.keys.back],
    [["/"], t.keys.search],
    [[command("K")], t.keys.palette],
    [["?"], t.keys.list],
  ];
  return (
    <div className="p-5">
      <h2 className="mb-4 text-title2 font-semibold">{t.keys.title}</h2>
      <dl className="grid grid-cols-[auto_1fr] items-center gap-x-6 gap-y-2">
        {rows.map(([keys, does]) => (
          <div key={does} className="contents">
            <dt className="flex gap-1">
              {keys.map((key) => (
                <Key key={key}>{key}</Key>
              ))}
            </dt>
            <dd>{does}</dd>
          </div>
        ))}
        {AREAS.map(([area, , key, word]) => (
          <div key={area} className="contents">
            <dt className="flex items-center gap-1">
              <Key>g</Key> <span className="text-text-2">{t.keys.followed}</span> <Key>{key}</Key>
            </dt>
            <dd>{word()}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

const command = (key: string) => (/Mac|iP/.test(navigator.platform) ? `⌘ ${key}` : `Ctrl ${key}`);

/** When every answer on screen last arrived. */
function Updated() {
  const fetching = useIsFetching();
  const [at, setAt] = useState<number | null>(null);
  useEffect(() => {
    if (fetching === 0) setAt(Math.floor(Date.now() / 1000));
  }, [fetching]);
  if (at === null) return null;
  return (
    <time dateTime={machine(at)} className="text-callout text-text-2 max-lg:hidden">
      {t.shell.updated(clock(at))}
    </time>
  );
}

const writes = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable || /^(INPUT|SELECT|TEXTAREA)$/.test(target.tagName));

export function Shell({
  area,
  mode,
  user,
  scoped,
  writable,
  onArea,
  onSkip,
  onRefresh,
  onSignOut,
  children,
}: {
  area: Area | null;
  mode: Session["mode"];
  user: string | null;
  /** The person has gateways to work with. */
  scoped: boolean;
  writable: boolean;
  /** Open an area, or start it afresh when it is already on screen. */
  onArea: (target: Area) => void;
  onSkip: () => void;
  onRefresh: () => void;
  onSignOut: () => void;
  children: ReactNode;
}) {
  const [open, setOpen] = useState<"menu" | "palette" | "keys" | null>(null);
  const close = () => setOpen(null);
  const areas = user !== null && scoped;
  const queue = queueOf(area, parse(useHash()));
  const counts = useQueues(areas);

  const commands: Command[] = [
    ...(areas
      ? AREAS.map(([target, , key, word]) => ({
          id: target,
          name: word(),
          hint: `g ${key}`,
          run: () => onArea(target),
        }))
      : []),
    ...(areas
      ? QUEUES.map(([name]) => ({
          id: name,
          name: t.queues[name],
          ...(counts ? { hint: amount(counts[name]) } : {}),
          run: () => go(queueLink(name)),
        }))
      : []),
    ...(areas && writable
      ? [{ id: "new", name: t.orders.create, run: () => go(link("new")) }]
      : []),
    { id: "refresh", name: t.shell.refresh, run: onRefresh },
    { id: "keys", name: t.shell.keys, hint: "?", run: () => setOpen("keys") },
    { id: "speak", name: t.palette.speak, run: () => choose(lang === "de" ? "en" : "de") },
    { id: "out", name: t.shell.signOut, run: onSignOut },
  ];

  useEffect(() => {
    if (!user) return;
    let after = "";
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setOpen((now) => (now === "palette" ? null : "palette"));
        return;
      }
      const previous = after;
      after = "";
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return;
      if (writes(event.target) || document.querySelector("[role=dialog], [role=alertdialog]"))
        return;
      if (event.key === "?") setOpen("keys");
      else if (event.key === "/") {
        const search = document.querySelector<HTMLElement>("[data-search]");
        if (!search) return setOpen("palette");
        event.preventDefault();
        search.focus();
      } else if (event.key === "Escape")
        document.querySelector<HTMLElement>("a[data-back]")?.click();
      else if (event.key === "g") after = "g";
      else if (previous === "g" && areas) {
        const target = AREAS.find(([, , key]) => key === event.key)?.[0];
        if (target) onArea(target);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [user, areas, onArea]);

  const rail = (
    <Rail
      area={area}
      mode={mode}
      areas={areas}
      queue={queue}
      counts={counts}
      onQueue={close}
      onArea={(target, event) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey) return;
        event.preventDefault();
        close();
        onArea(target);
      }}
      onKeys={() => setOpen("keys")}
    />
  );
  return (
    <div className="min-h-dvh md:grid md:grid-cols-[var(--rail)_minmax(0,1fr)]">
      {/* A button: the hash is the route, so a #main link would navigate. */}
      <button
        type="button"
        className="skip sr-only z-50 rounded-control bg-surface-raised px-4 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2"
        onClick={onSkip}
      >
        {t.shell.skip}
      </button>
      <aside
        aria-label={t.desk}
        className="sticky top-0 h-dvh border-e border-separator max-md:hidden"
      >
        {rail}
      </aside>
      <div className="min-w-0">
        <header
          data-chrome
          className="material sticky top-0 z-10 flex h-(--topbar) items-center gap-2 border-b border-separator px-3 sm:px-6"
        >
          <span className="md:hidden">
            <Button look="quiet" icon="menu" label={t.shell.menu} onPress={() => setOpen("menu")} />
          </span>
          {user ? (
            <>
              <button
                type="button"
                onClick={() => setOpen("palette")}
                className="flex min-h-8 min-w-0 items-center gap-2 rounded-control border border-edge bg-surface px-2.5 text-text-2 sm:w-64"
              >
                <Icon name="search" className="shrink-0" />
                <span className="flex-1 text-left max-sm:sr-only">{t.shell.search}</span>
                <span className="max-sm:hidden" aria-hidden="true">
                  <Key>{command("K")}</Key>
                </span>
              </button>
              <span className="flex-1" />
              <Updated />
              <span className="truncate text-callout max-md:sr-only">
                {`${user} · ${writable ? t.shell.dispatcher : t.shell.viewer}`}
              </span>
              <Button look="quiet" icon="renew" label={t.shell.refresh} onPress={onRefresh} />
              <Button look="quiet" onPress={onSignOut}>
                {t.shell.signOut}
              </Button>
            </>
          ) : (
            <span className="text-text-2">{t.desk}</span>
          )}
        </header>
        {children}
      </div>
      <Overlay label={t.shell.areas} side open={open === "menu"} onClose={close}>
        {rail}
      </Overlay>
      <Overlay label={t.palette.title} open={open === "palette"} onClose={close}>
        <Palette commands={commands} onClose={close} />
      </Overlay>
      <Overlay label={t.keys.title} open={open === "keys"} onClose={close}>
        <Keys />
      </Overlay>
    </div>
  );
}
