# Contributing

By opening a pull request, you license your contribution under the [Platform Contributor License Agreement](CLA.md).

1. Run `just doctor`; it names what your machine lacks, with the fix. `just demo` shows the whole exchange.
2. Read [AGENTS.md](AGENTS.md): the ground rules, and the security-critical files that change only on explicit request.
3. Add a test that fails without your change, then run `just lint` and `just test`.

For a larger change, open an issue first. Report a vulnerability as [SECURITY.md](SECURITY.md) describes, never in an issue.
