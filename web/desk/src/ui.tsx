// The desk's building blocks, on the stack's tokens. API text is rendered only as React text (SR-002).
import { Fragment, type KeyboardEvent, type ReactNode, useSyncExternalStore } from "react";
import {
  Button as AriaButton,
  Dialog,
  DialogTrigger,
  Heading,
  Input,
  Label,
  Modal,
  ModalOverlay,
  TextField,
} from "react-aria-components";
import { Icon, type IconName, STATUS_ICON } from "./design/Icon";
import { type Instant, instant, machine } from "./format";
import { t } from "./words";

/** The four states that carry colour; any other state stays grey text. */
export type Tone = keyof typeof STATUS_ICON;

// Whole class names, so Tailwind finds them in the source.
const TINT: Record<Tone, string> = {
  critical: "bg-critical-fill text-critical",
  soon: "bg-soon-fill text-soon",
  done: "bg-done-fill text-done",
  info: "bg-info-fill text-info",
};

const TONES: Record<string, Tone> = {
  pending: "info",
  accepted: "done",
  completed: "done",
  failed: "critical",
  changed: "critical",
  queued: "info",
  running: "info",
  retry_wait: "info",
  stopped: "critical",
  unsynchronized: "critical",
  expired: "critical",
  alarm: "critical",
};

export const isOpen = (state: string) => ["queued", "running", "retry_wait"].includes(state);

/** A state as its word, its icon and its tint. */
export function Tag({ tone, children }: { tone?: Tone | undefined; children: ReactNode }) {
  if (!tone) return <span className="text-text-2">{children}</span>;
  return (
    <span
      data-status={tone}
      className={`inline-flex w-fit items-center gap-1 rounded-full px-2 py-0.5 text-callout whitespace-nowrap ${TINT[tone]}`}
    >
      <Icon name={STATUS_ICON[tone]} size={12} className="shrink-0" />
      {children}
    </span>
  );
}

/** The tag of a state the service names; a state this desk does not know is shown as sent. */
export function State({ state }: { state: string }) {
  const words: Record<string, string> = { ...t.marks, ...t.dispatchStates, ...t.states };
  return <Tag tone={TONES[state]}>{words[state] ?? state}</Tag>;
}

/** A sentence that carries a state; without one it stays grey. */
export function Note({ tone, children }: { tone?: Tone | undefined; children: ReactNode }) {
  return (
    <div
      data-status={tone}
      className={`mt-3 flex max-w-prose items-start gap-2 rounded-control px-3 py-2 wrap-anywhere ${tone ? TINT[tone] : "bg-fill"}`}
    >
      {tone ? <Icon name={STATUS_ICON[tone]} className="mt-px shrink-0" /> : null}
      <p>{children}</p>
    </div>
  );
}

const control =
  "inline-flex min-h-8 items-center justify-center gap-1.5 rounded-control border px-3 py-1 no-underline transition-colors hover:no-underline disabled:opacity-50";
const looks = {
  default: "border-edge bg-surface text-text hover:bg-fill",
  primary: "border-accent bg-accent font-semibold text-text-on-accent hover:brightness-110",
  quiet: "border-transparent bg-transparent text-text-2 hover:bg-fill hover:text-text",
};
type Look = keyof typeof looks;

export function Button({
  children,
  look = "default",
  pending = false,
  type = "button",
  icon,
  onPress,
  label,
}: {
  children?: ReactNode;
  look?: Look;
  pending?: boolean;
  type?: "button" | "submit";
  icon?: IconName;
  onPress?: () => void;
  /** The name of a button that shows only its icon, from the catalogue. */
  label?: string;
}) {
  return (
    <AriaButton
      type={type}
      {...(onPress ? { onPress } : {})}
      {...(label ? { "aria-label": label } : {})}
      isDisabled={pending}
      className={`${control} ${looks[look]}`}
    >
      {icon ? <Icon name={icon} className="shrink-0" /> : null}
      {pending ? t.view.working : children}
    </AriaButton>
  );
}

export function ActionLink({
  href,
  children,
  look = "default",
}: {
  href: string;
  children: ReactNode;
  look?: Look;
}) {
  return (
    <a href={href} className={`${control} ${looks[look]}`}>
      {children}
    </a>
  );
}

/** A link onward, or with `back` to where the view came from (Esc follows it). */
export function Onward({
  href,
  back = false,
  children,
}: {
  href: string;
  back?: boolean;
  children: ReactNode;
}) {
  return (
    <a
      href={href}
      data-back={back || undefined}
      className={`inline-flex min-h-6 items-center gap-1 ${back ? "mb-2" : ""}`}
    >
      {back ? <Icon name="back" size={14} /> : null}
      {children}
      {back ? null : <Icon name="chevron" size={14} />}
    </a>
  );
}

export function Title({
  children,
  detail,
  action,
}: {
  children: string;
  detail?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="mb-5 flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
      <div className="min-w-0">
        <h1 className="text-large-title font-semibold">{children}</h1>
        {detail ? <div className="measure mt-1 text-text-2 wrap-anywhere">{detail}</div> : null}
      </div>
      {action ? <div className="flex flex-wrap items-center gap-2">{action}</div> : null}
    </div>
  );
}

export function Panel({
  title,
  aside,
  children,
}: {
  title?: ReactNode;
  aside?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="mb-4 rounded-panel border border-separator bg-surface p-4 sm:p-5">
      {title || aside ? (
        <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
          {typeof title === "string" ? (
            <h2 className="text-title2 font-semibold">{title}</h2>
          ) : (
            title
          )}
          {aside}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export type Fact = [label: string, value: ReactNode];

/** What is known, line by line; a fact that does not apply is left out with `false`. */
export function Facts({ items }: { items: (Fact | false | null | undefined)[] }) {
  return (
    <dl className="grid gap-x-6 sm:gap-y-2 sm:grid-cols-[minmax(9rem,auto)_1fr]">
      {items.map((item) =>
        item ? (
          <Fragment key={item[0]}>
            <dt className="text-text-2">{item[0]}</dt>
            <dd className="num min-w-0 max-sm:mb-2">{item[1]}</dd>
          </Fragment>
        ) : null,
      )}
    </dl>
  );
}

/** Arrow keys move between the links that open a row; Enter follows the link itself. */
export function walk(event: KeyboardEvent<HTMLElement>) {
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (!step) return;
  const rows = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-row]")];
  const at = rows.findIndex((row) => row.contains(document.activeElement));
  const next = rows[at + step]?.querySelector<HTMLElement>("a");
  if (at < 0 || !next) return;
  event.preventDefault();
  next.focus();
}

export function Table({
  headers,
  rows,
  empty,
}: {
  headers: string[];
  rows: { key: string; cells: ReactNode[] }[];
  empty: ReactNode;
}) {
  if (!rows.length) return <div className="py-4 text-text-2">{empty}</div>;
  // On a phone each row becomes a card whose cells carry their column name.
  return (
    <div className="-mx-1 px-1 sm:overflow-x-auto">
      <table className="w-full border-collapse text-left">
        <thead className="max-sm:sr-only">
          <tr className="border-b border-separator text-callout text-text-2">
            {headers.map((header) => (
              <th key={header} scope="col" className="px-2 py-1.5 font-normal first:ps-0">
                {header}
              </th>
            ))}
          </tr>
        </thead>
        <tbody onKeyDown={walk}>
          {rows.map((row) => (
            <tr
              key={row.key}
              data-row
              className="border-b border-separator last:border-0 hover:bg-fill max-sm:grid max-sm:grid-cols-2 max-sm:gap-x-4 max-sm:gap-y-2 max-sm:py-3"
            >
              {row.cells.map((cell, n) => (
                <td
                  // biome-ignore lint/suspicious/noArrayIndexKey: columns are positional
                  key={n}
                  data-label={headers[n]}
                  className="align-top max-sm:min-w-0 max-sm:wrap-anywhere max-sm:before:block max-sm:before:text-callout max-sm:before:text-text-2 max-sm:before:content-[attr(data-label)] sm:px-2 sm:py-2 sm:first:ps-0"
                >
                  {cell}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

const field =
  "min-h-8 w-full rounded-control border border-edge bg-surface px-2.5 py-1 text-body font-normal text-text placeholder:text-text-2";
export const labelClass = "flex min-w-0 flex-col gap-1 font-semibold";

export function Field({
  label,
  name,
  search = false,
  ...input
}: {
  label: string;
  name: string;
  /** The field the `/` key goes to. */
  search?: boolean;
  defaultValue?: string;
  placeholder?: string;
  type?: string;
  required?: boolean;
  maxLength?: number;
  minLength?: number;
  min?: number;
  max?: number;
  pattern?: string;
  autoComplete?: string;
}) {
  const { defaultValue = "", type = "text", required = false, ...rest } = input;
  return (
    <TextField
      name={name}
      defaultValue={defaultValue}
      type={type}
      isRequired={required}
      className={`${labelClass} flex-[1_1_12rem]`}
    >
      <Label>{label}</Label>
      <Input className={field} spellCheck={false} data-search={search || undefined} {...rest} />
    </TextField>
  );
}

/** A native select: the browser's own keyboard and type-ahead behaviour. */
export function Choice({
  label,
  name,
  value,
  options,
}: {
  label: string;
  name: string;
  value?: string | undefined;
  options: [string, string][];
}) {
  return (
    <label className={`${labelClass} flex-[1_1_10rem] sm:flex-none`}>
      {label}
      {/* Named by the label alone: its text would otherwise include every option. */}
      <select name={name} defaultValue={value} aria-label={label} className={field}>
        {options.map(([key, text]) => (
          <option key={key} value={key}>
            {text}
          </option>
        ))}
      </select>
    </label>
  );
}

export { field as fieldClass };

export function Actions({ children }: { children: ReactNode }) {
  return <div className="mt-3 flex flex-wrap items-center gap-2">{children}</div>;
}

/** A page to go to, or a cursor the service left empty. */
type Neighbour = [href: string, text: string] | false | "" | 0 | null | undefined;

/** The first and the neighbouring page of a list the service pages. */
export function Pages({
  first,
  previous,
  next,
}: {
  first?: string | false;
  previous?: Neighbour;
  next?: Neighbour;
}) {
  if (!first && !previous && !next) return null;
  return (
    <Actions>
      {previous ? (
        <ActionLink href={previous[0]}>
          <Icon name="back" size={14} />
          {previous[1]}
        </ActionLink>
      ) : null}
      {next ? (
        <ActionLink href={next[0]}>
          {next[1]}
          <Icon name="chevron" size={14} />
        </ActionLink>
      ) : null}
      {first ? (
        <ActionLink look="quiet" href={first}>
          {t.view.firstPage}
        </ActionLink>
      ) : null}
    </Actions>
  );
}

export function Actor({ label, id }: { label: string; id?: string | null | undefined }) {
  return (
    <>
      {label}
      {id && id !== label ? <span className="text-text-2"> ({id})</span> : null}
    </>
  );
}

export function Time({ at, children = instant(at) }: { at: Instant; children?: string }) {
  return <time dateTime={machine(at)}>{children}</time>;
}

/** A key to press. */
export const Key = ({ children }: { children: ReactNode }) => (
  <kbd className="inline-grid min-w-5 place-items-center rounded-sm border border-separator bg-surface px-1 font-sans text-caption text-text-2">
    {children}
  </kbd>
);

/** An ID too long for its line, such as a fingerprint. */
export function Hex({ children }: { children: string }) {
  return <span className="num break-all text-text-2">{children}</span>;
}

/** More, one step away. */
export function Disclosure({
  summary,
  onOpen,
  children,
}: {
  summary: string;
  onOpen?: (open: boolean) => void;
  children: ReactNode;
}) {
  return (
    <details className="my-2" onToggle={(event) => onOpen?.(event.currentTarget.open)}>
      <summary className="w-fit min-h-6 text-accent">{summary}</summary>
      <div className="mt-2">{children}</div>
    </details>
  );
}

const overlay = "fixed inset-0 z-50 flex bg-fill-strong backdrop-blur-xs";
const sheet = "bg-surface-raised text-text outline-none";

/** A dialog over the desk, in the middle or as a sheet on the leading edge. */
export function Overlay({
  label,
  side = false,
  open,
  onClose,
  children,
}: {
  label: string;
  side?: boolean;
  open: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <ModalOverlay
      isDismissable
      isOpen={open}
      onOpenChange={(now) => !now && onClose()}
      className={side ? overlay : `${overlay} items-start justify-center p-4 pt-[12vh]`}
    >
      <Modal
        className={
          side
            ? "h-full w-(--rail)"
            : "max-h-[80vh] w-full max-w-lg overflow-y-auto rounded-panel border border-separator"
        }
      >
        <Dialog aria-label={label} className={`${sheet} h-full`}>
          {children}
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}

/** Ask before something leaves the house, and show what goes out. */
export function Ask({
  action,
  question,
  confirm,
  pending,
  onConfirm,
  children,
}: {
  action: string;
  question: string;
  confirm: string;
  pending: boolean;
  onConfirm: () => void;
  children: ReactNode;
}) {
  return (
    <DialogTrigger>
      <Button look="primary" pending={pending}>
        {action}
      </Button>
      <ModalOverlay
        isDismissable
        className={`${overlay} items-start justify-center overflow-y-auto p-4 pt-[12vh]`}
      >
        <Modal className="w-full max-w-lg rounded-panel border border-separator bg-surface-raised">
          <Dialog role="alertdialog" className={`${sheet} rounded-panel p-5`}>
            {({ close }) => (
              <>
                <Heading slot="title" className="mb-2 text-title2 font-semibold">
                  {question}
                </Heading>
                {children}
                <div className="mt-5 flex flex-wrap justify-end gap-2">
                  <Button onPress={close}>{t.view.cancel}</Button>
                  <Button
                    look="primary"
                    onPress={() => {
                      close();
                      onConfirm();
                    }}
                  >
                    {confirm}
                  </Button>
                </div>
              </>
            )}
          </Dialog>
        </Modal>
      </ModalOverlay>
    </DialogTrigger>
  );
}

/** Nothing for a moment, then a skeleton in the content's shape. */
export function Loading({ rows = 4 }: { rows?: number }) {
  return (
    <div role="status" className="animate-later py-2">
      <span className="sr-only">{t.view.loading}</span>
      <div aria-hidden="true" className="grid gap-3">
        {Array.from({ length: rows }, (_, n) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: identical bars
          <div key={n} className="h-4 rounded-control bg-fill-strong last:w-2/3" />
        ))}
      </div>
    </div>
  );
}

/** A part of a view that could not be read: why, and the next step. The rest keeps working. */
export function Failure({ error, retry }: { error: Error; retry: () => void }) {
  return (
    <>
      <Note tone="critical">{error.message}</Note>
      <Actions>
        <Button icon="renew" onPress={retry}>
          {t.view.retry}
        </Button>
      </Actions>
    </>
  );
}

function useMedia(query: string) {
  // jsdom has no matchMedia, so tests see the narrow desk.
  const media = window.matchMedia?.(query);
  return useSyncExternalStore(
    (changed) => {
      media?.addEventListener("change", changed);
      return () => media?.removeEventListener("change", changed);
    },
    () => media?.matches ?? false,
  );
}
/** Room for the rail, a list and its detail side by side. */
export const useRoomForList = () => useMedia("(width >= 75rem)");

/** The list a detail was opened from, beside it: one tab stop, arrow keys inside. */
export function ListPane({
  label,
  rows,
}: {
  label: string;
  rows: { key: string; href: string; current: boolean; content: ReactNode }[];
}) {
  const stop = Math.max(
    0,
    rows.findIndex((row) => row.current),
  );
  return (
    <aside
      aria-label={label}
      className="sticky top-(--topbar) h-[calc(100dvh-var(--topbar))] w-(--pane-list) shrink-0 max-[75rem]:hidden overflow-y-auto border-e border-separator p-2"
    >
      <ul onKeyDown={walk} className="grid gap-0.5">
        {rows.map((row, n) => (
          <li key={row.key} data-row>
            <a
              href={row.href}
              tabIndex={n === stop ? 0 : -1}
              aria-current={row.current ? "true" : undefined}
              className="grid gap-1 rounded-control px-2.5 py-2 text-text no-underline hover:bg-fill hover:no-underline focus-visible:-outline-offset-3 aria-[current]:bg-fill-strong"
            >
              {row.content}
            </a>
          </li>
        ))}
      </ul>
    </aside>
  );
}
