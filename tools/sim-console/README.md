# sim-console

The browser shell of the two simulators, [mme-sim](../mme-sim/) and [smgw-sim](../smgw-sim/). It is a private library, not a process.

It serves the layout, styles and helpers (`web/`) on a loopback-only listener behind a per-start access link, with a Host check, a request budget, problem details and strict security headers. Each simulator passes its page as `Page { role, script }` and its own API router; the page is an ES module (`tools/<simulator>/web/*.js`) that imports the helpers from `./app.js` and exports `workspace`, `nav` and `render`. It needs no Node toolchain.

The GWA desk does not use it: `gwad` is built on [gwa-service](../../crates/gwa-service/) and serves the React [desk](../../web/desk/), so a simulator links no administrator code (`scripts/service_build.py` checks this).
