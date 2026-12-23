# GWA desk

The desk dispatchers and viewers use every shift: work queues with live counts, orders and their receipts one at a time or a page at once, the gateway directory, and each gateway's state, alarms and logs. It never shows a meter value. React 19 and strict TypeScript, styled with Tailwind CSS 4 on the open utility stack's design, with React Aria Components for controls and TanStack Query for server state. `gwad ui --desk web/desk/dist` serves it.

<a href="../../site/static/img/desk-gateway-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../../site/static/img/desk-gateway-dark.webp"><img src="../../site/static/img/desk-gateway-light.webp" alt="A gateway's page with its state, an open alarm and its system log" width="1280"></picture></a>

## Run it

Node comes from `.node-version` (26). `npm ci` runs no install script (`.npmrc`).

```sh
just dev           # seeded estate from source, desk with hot reload on :5173
just desk          # npm ci and build web/desk/dist
just desk-dev      # only the desk on :5173, proxied to a gwad on 127.0.0.1:8080 (GWAD_URL overrides)
just desk-check    # generated API types current, tsc, Biome, design lint, Vitest, build; part of `just lint`
just screenshots   # site/static/img/desk-*.webp from the lab, in light and dark
```

The development server also shows every component in every state at `/dev/gallery`. `node xtask/check-gallery.cjs` runs axe over it in both languages, light, dark and more contrast; it needs Playwright and no database.

`just dev` prints the desk link with its credential. For `desk-dev`, start `gwad ui 127.0.0.1:8080` yourself and add `#access=` and a credential from `gwad grant` to the Vite address.

## Rules

- **The contract is generated.** `src/api/schema.d.ts` comes from `schemas/api/v1/openapi.json` with `npm run gen`. Never edit it; `npm run check` fails when it is stale. Every call goes through `src/api/client.ts`.
- **The desk decides nothing.** Permissions, states and results come from `gwad`; the desk shows them and hides write controls from viewers, but the API enforces them.
- **No reading, exact times.** The desk never holds one. Only `src/format.ts` turns an instant into text, in Europe/Berlin with the zone named; the order form takes its quarter-hour in UTC and shows the German time beside it.
- **API text is text.** Render it as React children only; Biome refuses `dangerouslySetInnerHTML`, and the CSP allows no inline script.
- **Routes keep their shape.** Views are hash routes (`#orders?…`, `#order/7`, `#order/7/dispatches/1`, `#new`, `#routes`, `#gateway/…`), because the organization sign-in validates its return target against that grammar.
- **The design is a copy.** `src/design/stack.css` and `Icon.tsx` come unchanged from the open utility stack; `tools/sim-console/web/app.css` starts with the same sheet. To update, copy them again and put their new sums in `scripts/design-lint.mjs`. The desk's own tokens are in `src/design/desk.css`. The lint fails on a raw colour, a raw duration, a size off the type ramp and a word outside the catalogue.
- **Every word comes from `src/words.ts`.** German is the source and English is typed against the same keys. The desk speaks the browser's language until someone chooses one in the rail.
- **A state is a word, an icon and a tint.** `State` in `src/ui.tsx` holds the tint of each state; a state without one stays grey.
- **Ask before it leaves the house.** Dispatching an order shows what goes out and asks once.
- **The tab forgets.** The credential and read drafts live in session storage only and are removed, with every cached answer, on sign-out and on a 401.
- **Labels are the test's handles.** `xtask/check-consoles.cjs` and `xtask/check-workforce.cjs` find controls by role and text, in English, and the first allows no axe violation of any impact in any view. Change an English label there too.
