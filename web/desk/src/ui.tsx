// The desk's building blocks. API text is rendered only as React text (SR-002).
import type { ReactNode } from "react";
import { Button as AriaButton, Input, Label, TextField } from "react-aria-components";

const pills: Record<string, [string, string]> = {
  pending: ["Pending", "bg-warn-soft text-warn"],
  accepted: ["Accepted", "bg-ok-soft text-ok"],
  failed: ["Refused", "bg-danger-soft text-danger"],
  superseded: ["Superseded", "bg-quiet-soft text-quiet"],
  changed: ["Target changed", "bg-danger-soft text-danger"],
  queued: ["Queued", "bg-info-soft text-info"],
  running: ["In progress", "bg-info-soft text-info"],
  retry_wait: ["Waiting to retry", "bg-warn-soft text-warn"],
  completed: ["Completed", "bg-ok-soft text-ok"],
  stopped: ["Stopped", "bg-danger-soft text-danger"],
  closed: ["Closed", "bg-quiet-soft text-quiet"],
  active: ["Active", "bg-ok-soft text-ok"],
  retired: ["Retired", "bg-quiet-soft text-quiet"],
  synchronized: ["Synchronized", "bg-ok-soft text-ok"],
  unsynchronized: ["Not synchronized", "bg-danger-soft text-danger"],
  expiring: ["Certificate expiring", "bg-warn-soft text-warn"],
  expired: ["Certificate expired", "bg-danger-soft text-danger"],
  alarm: ["Alarm", "bg-danger-soft text-danger"],
  acknowledged: ["Acknowledged", "bg-quiet-soft text-quiet"],
};

export const states: Record<string, string> = {
  pending: "Pending",
  accepted: "Accepted",
  completed: "Completed",
  failed: "Refused",
  superseded: "Superseded",
};

/** What the gateway is asked to do: deliver values to its EMT, or report on itself. */
export const kinds: Record<string, string> = {
  historic: "Historic export",
  on_demand: "On-demand delivery",
  state: "Gateway state",
  system_log: "System log",
  calibration_log: "Calibration log",
};

export const dispatchStates: Record<string, string> = {
  queued: "Queued",
  running: "In progress",
  retry_wait: "Waiting to retry",
  completed: "Completed",
  stopped: "Stopped",
  closed: "Closed",
};

export const isOpen = (state: string) => ["queued", "running", "retry_wait"].includes(state);

export function Pill({ state, label }: { state: string; label?: string }) {
  const [text, tone] = pills[state] ?? [state, "bg-neutral-soft text-neutral"];
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-semibold whitespace-nowrap ${tone}`}
    >
      <span aria-hidden="true" className="size-1.5 rounded-full bg-current opacity-70" />
      {label ?? text}
    </span>
  );
}

const control =
  "inline-flex min-h-11 items-center justify-center gap-2 rounded-md border px-4 py-2 font-semibold no-underline transition-colors hover:no-underline disabled:cursor-wait disabled:opacity-55";
const tones = {
  default: "border-field bg-panel text-ink hover:border-accent hover:bg-accent-soft",
  primary:
    "border-accent bg-accent text-on-accent hover:border-accent-strong hover:bg-accent-strong",
  quiet: "border-transparent bg-transparent text-muted hover:bg-accent-soft hover:text-ink",
};
type Tone = keyof typeof tones;

export function Button({
  children,
  tone = "default",
  pending = false,
  type = "button",
  onPress,
  id,
}: {
  children: ReactNode;
  tone?: Tone;
  pending?: boolean;
  type?: "button" | "submit";
  onPress?: () => void;
  id?: string;
}) {
  return (
    <AriaButton
      type={type}
      {...(id ? { id } : {})}
      {...(onPress ? { onPress } : {})}
      isDisabled={pending}
      className={`${control} ${tones[tone]} cursor-pointer`}
    >
      {pending ? "Working…" : children}
    </AriaButton>
  );
}

export function ActionLink({
  href,
  children,
  tone = "default",
}: {
  href: string;
  children: ReactNode;
  tone?: Tone;
}) {
  return (
    <a href={href} className={`${control} ${tones[tone]}`}>
      {children}
    </a>
  );
}

export function Back({ href, children }: { href: string; children: string }) {
  return (
    <a href={href} className="mb-3 inline-block font-medium">
      ← {children}
    </a>
  );
}

export function Title({
  kicker,
  children,
  detail,
  action,
}: {
  kicker: string;
  children: string;
  detail?: string | undefined;
  action?: ReactNode;
}) {
  return (
    <div className="mb-6 flex flex-wrap items-end justify-between gap-4">
      <div className="min-w-0">
        <span className="font-mono text-xs font-semibold tracking-widest text-muted uppercase">
          {kicker}
        </span>
        <h1 className="mt-1 text-4xl font-semibold break-words sm:text-5xl">{children}</h1>
        {detail ? <p className="mt-2 text-muted break-words">{detail}</p> : null}
      </div>
      {action}
    </div>
  );
}

export function Panel({
  title,
  aside,
  children,
}: {
  title?: string;
  aside?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="mb-5 rounded-xl border border-line bg-panel p-5 shadow-[0_1px_2px_rgb(0_0_0/0.04)] sm:p-6">
      {title || aside ? (
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          {title ? <h2 className="text-xl font-semibold">{title}</h2> : <span />}
          {aside}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export function Facts({ items }: { items: [string, ReactNode][] }) {
  return (
    <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[minmax(10rem,auto)_1fr]">
      {items.map(([label, value]) => (
        <div key={label} className="contents">
          <dt className="text-sm font-medium text-muted">{label}</dt>
          <dd className="min-w-0 break-words">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function Table({
  headers,
  rows,
  empty,
}: {
  headers: string[];
  rows: { key: string; cells: ReactNode[] }[];
  empty: string;
}) {
  if (!rows.length) return <p className="py-6 text-muted">{empty}</p>;
  // On a phone each row becomes a card whose cells carry their column name.
  return (
    <div className="sm:overflow-x-auto">
      <table className="w-full border-collapse text-left text-sm">
        <thead className="max-sm:sr-only">
          <tr className="border-b border-line text-xs tracking-wide text-muted uppercase">
            {headers.map((header) => (
              <th key={header} scope="col" className="px-3 py-2 font-semibold">
                {header}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr
              key={row.key}
              className="border-b border-line last:border-0 max-sm:grid max-sm:grid-cols-2 max-sm:gap-x-4 max-sm:gap-y-2 max-sm:py-4"
            >
              {row.cells.map((cell, n) => (
                <td
                  // biome-ignore lint/suspicious/noArrayIndexKey: columns are positional
                  key={n}
                  data-label={headers[n]}
                  className="align-top sm:px-3 sm:py-3 max-sm:min-w-0 max-sm:before:block max-sm:before:text-xs max-sm:before:font-semibold max-sm:before:tracking-wide max-sm:before:text-muted max-sm:before:uppercase max-sm:before:content-[attr(data-label)]"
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

export const fieldClass =
  "min-h-11 w-full rounded-md border border-field bg-panel px-3 py-2 text-ink placeholder:text-muted";

export function Field({
  label,
  name,
  ...input
}: {
  label: string;
  name: string;
  defaultValue?: string;
  placeholder?: string;
  type?: string;
  required?: boolean;
  maxLength?: number;
  minLength?: number;
  pattern?: string;
  autoComplete?: string;
  step?: number;
}) {
  return (
    <TextField
      name={name}
      defaultValue={input.defaultValue ?? ""}
      type={input.type ?? "text"}
      isRequired={input.required ?? false}
      className="flex min-w-0 flex-[1_1_12rem] flex-col gap-1.5"
    >
      <Label className="text-sm font-medium">{label}</Label>
      <Input
        className={fieldClass}
        spellCheck={false}
        {...(input.placeholder ? { placeholder: input.placeholder } : {})}
        {...(input.maxLength ? { maxLength: input.maxLength } : {})}
        {...(input.minLength ? { minLength: input.minLength } : {})}
        {...(input.pattern ? { pattern: input.pattern } : {})}
        {...(input.autoComplete ? { autoComplete: input.autoComplete } : {})}
        {...(input.step ? { step: input.step } : {})}
      />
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
  value: string;
  options: [string, string][];
}) {
  return (
    <label className="flex min-w-0 flex-[1_1_12rem] flex-col gap-1.5 text-sm font-medium sm:flex-none">
      {label}
      <select name={name} defaultValue={value} className={`${fieldClass} text-base font-normal`}>
        {options.map(([key, text]) => (
          <option key={key} value={key}>
            {text}
          </option>
        ))}
      </select>
    </label>
  );
}

export function Note({ children }: { children: ReactNode }) {
  return (
    <p className="mt-4 rounded-md border-l-4 border-warn bg-warn-soft px-4 py-3 text-warn">
      {children}
    </p>
  );
}

export function Actions({ children }: { children: ReactNode }) {
  return <div className="mt-4 flex flex-wrap items-center gap-3">{children}</div>;
}

export function Actor({ label, id }: { label: string; id?: string | null | undefined }) {
  return (
    <>
      {label}
      {id && id !== label ? <span className="text-muted"> ({id})</span> : null}
    </>
  );
}

export function Hex({ children }: { children: string }) {
  return <code className="text-muted">{children}</code>;
}
