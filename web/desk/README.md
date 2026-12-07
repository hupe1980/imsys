# GWA desk

The desk dispatchers and viewers use every shift: the orders, new historic or on-demand orders, dispatch with a live receipt, the gateway's answer, revision review and the gateway directory. It never shows a meter value. React 19 and strict TypeScript, styled with Tailwind CSS 4, with React Aria Components for controls and TanStack Query for server state. `gwad ui --desk web/desk/dist` serves it.

| Orders                                                                                                                                                                                                                                                                                   | New order                                                                                                                                                                                                                                                                                                                                   | On a phone                                                                                                                                                                                              |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| <a href="../site/static/img/desk-orders-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../site/static/img/desk-orders-dark.webp"><img src="../site/static/img/desk-orders-light.webp" alt="The orders list" width="420"></picture></a> | <a href="../site/static/img/desk-new-order-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../site/static/img/desk-new-order-dark.webp"><img src="../site/static/img/desk-new-order-light.webp" alt="The new-order form with the historic and on-demand choice" width="420"></picture></a> | <a href="../site/static/img/desk-phone-order-light.webp" title="Open full size"><picture><img src="../site/static/img/desk-phone-order-light.webp" alt="An order on a phone" width="200"></picture></a> |

## Run it

Node comes from `.node-version` (26). `npm ci` runs no install script (`.npmrc`).

```sh
just dev           # seeded estate from source, desk with hot reload on :5173
just desk          # npm ci and build web/desk/dist
just desk-dev      # only the desk on :5173, proxied to a gwad on 127.0.0.1:8080 (GWAD_URL overrides)
just desk-check    # generated API types current, tsc, Biome, Vitest, build; part of `just lint`
just screenshots   # site/static/img/desk-*.webp from the lab, in light and dark
```

`just dev` prints the desk link with its credential. For `desk-dev`, start `gwad ui 127.0.0.1:8080` yourself and add `#access=` and a credential from `gwad grant` to the Vite address.

## Rules

- **The contract is generated.** `src/api/schema.d.ts` comes from `schemas/api/v1/openapi.json` with `npm run gen`. Never edit it; `npm run check` fails when it is stale. Every call goes through `src/api/client.ts`.
- **The desk decides nothing.** Permissions, states and results come from `gwad`; the desk shows them and hides write controls from viewers, but the API enforces them.
- **Readings stay exact.** Only `src/format.ts` turns a reading or an instant into text, from the coefficient and scale as integers, in UTC.
- **API text is text.** Render it as React children only; Biome refuses `dangerouslySetInnerHTML`, and the CSP allows no inline script.
- **Routes keep their shape.** Views are hash routes (`#orders?…`, `#order/7`, `#order/7/dispatches/1`, `#new`, `#routes`, `#gateway/…`), because the organization sign-in validates its return target against that grammar.
- **The tab forgets.** The credential and read drafts live in session storage only and are removed, with every cached answer, on sign-out and on a 401.
- **Labels are the test's handles.** `xtask/check-consoles.cjs` and `xtask/check-workforce.cjs` find controls by role and text, and scan every view with axe in both colour schemes. Change a label there too.
