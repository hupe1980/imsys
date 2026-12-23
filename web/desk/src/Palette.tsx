// The command palette: every area and action by name, and what typed text can open directly.
import { useState } from "react";
import { Autocomplete, Input, Menu, MenuItem, TextField } from "react-aria-components";
import { Icon } from "./design/Icon";
import { go, link } from "./route";
import { Key } from "./ui";
import { t } from "./words";

export interface Command {
  id: string;
  name: string;
  hint?: string;
  run: () => void;
}

/** What typed text can open: an order by number, a gateway by recipient, or a search for either. */
function finds(text: string): Command[] {
  const typed = text.trim();
  if (!typed) return [];
  const order = /^#?([1-9]\d{0,17})$/.exec(typed)?.[1];
  if (order && (typed.startsWith("#") || typed.length < 18))
    return [{ id: "order", name: t.palette.order(order), run: () => go(link(`order/${order}`)) }];
  const recipient = typed.toLowerCase();
  if (/^[a-f0-9]{18}$/.test(recipient))
    return [
      {
        id: "gateway",
        name: t.palette.gateway(recipient),
        run: () => go(link(`gateway/${recipient}`)),
      },
    ];
  return [
    { id: "find", name: t.palette.find(typed), run: () => go(link("routes", { search: typed })) },
    {
      id: "orders-of",
      name: t.palette.findOrders(typed),
      run: () => go(link("orders", { search: typed })),
    },
  ];
}

export function Palette({ commands, onClose }: { commands: Command[]; onClose: () => void }) {
  const [text, setText] = useState("");
  const words = text.trim().toLowerCase().split(/\s+/);
  const shown = [
    ...commands.filter((c) => words.every((word) => c.name.toLowerCase().includes(word))),
    ...finds(text),
  ];
  return (
    <Autocomplete inputValue={text} onInputChange={setText}>
      <TextField
        autoFocus
        aria-label={t.palette.title}
        className="flex items-center gap-2 border-b border-separator px-4"
      >
        <Icon name="search" className="shrink-0 text-text-2" />
        <Input
          placeholder={t.palette.placeholder}
          className="h-12 w-full bg-transparent text-title3 outline-none placeholder:text-text-2"
        />
      </TextField>
      <Menu
        aria-label={t.palette.results}
        items={shown}
        dependencies={[text]}
        onAction={(id) => {
          onClose();
          shown.find((c) => c.id === id)?.run();
        }}
        renderEmptyState={() => <p className="p-3 text-text-2">{t.palette.none}</p>}
        className="p-1.5 outline-none"
      >
        {(entry) => (
          <MenuItem
            id={entry.id}
            textValue={entry.name}
            className="flex min-h-8 cursor-pointer items-center justify-between gap-3 rounded-control px-3 outline-none data-[focused]:bg-fill-strong"
          >
            {entry.name}
            {entry.hint ? <Key>{entry.hint}</Key> : null}
          </MenuItem>
        )}
      </Menu>
    </Autocomplete>
  );
}
