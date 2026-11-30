# gwa-service

The HTTP shell [gwad](../../services/gwad/) is built on, like `mako-service`, `emob-service` and `esales-service` in the other platforms. Unpublished: the published crates carry no daemon shell (D-018).

- **Problem details.** `Problem`, `problem`, `invalid` and `unavailable` answer RFC 9457 `application/problem+json`. The `problems` layer turns the framework's own refusals (an unparsable path or query, malformed JSON, a body over 4 KiB, an unknown path or method) into problem details too; a server error never carries internal text.
- **The guard.** `Desk::bind` refuses a non-loopback address. Every request must name the desk's own Host; 24 run at a time (429 with `Retry-After` beyond), and one that takes 32 seconds is answered 504.
- **Headers.** A strict Content-Security-Policy (`script-src 'self'`, `connect-src 'self'`, `form-action 'none'`, `frame-ancestors 'none'`), `no-referrer`, `nosniff`, and `Cache-Control: no-store` on everything except hashed desk assets.
- **The desk's files.** `DeskFiles::load(dir)` reads the built desk once at start: regular files only, no symlinks, at most 16 MiB, `index.html` required. A request is an exact lookup in that map, so no path reaches the file system. Files under `assets/` are cached immutably.
- **Sign-in mode.** `GET /desk.json` tells the desk whether it signs in with a credential from `gwad grant` or with the organization's OpenID Connect provider, whose routes `Workforce` mounts.

Probes and metrics stay in `gwad`, which owns the database they read.
