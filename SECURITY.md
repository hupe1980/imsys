# Security policy

This page explains how to report a vulnerability in imsys and what happens next. The security boundaries are described in the [security guide](https://hupe1980.github.io/imsys/guide/security/).

## Report privately

Use GitHub's private vulnerability reporting: <https://github.com/hupe1980/imsys/security/advisories/new>. Do not open a public issue, pull request or discussion for a vulnerability.

A useful report names the commit or version, the component (a crate, `gwad`, the desk, `smgw-sim`, `mme-sim` or a script), the steps that reproduce it and what an attacker gains. Reports can be in English or German.

## In scope

- The crates, `gwad` under `services/` with its MCP tools, the desk under `web/desk/`, the simulators under `tools/` and the scripts that build or check them.
- The released image `ghcr.io/hupe1980/imsys-gwad` and the workflows that build it and sign its attestations. Verify an image with `gh attestation verify oci://ghcr.io/hupe1980/imsys-gwad:VERSION --repo hupe1980/imsys`.
- Anything that lets a meter value reach the administrator, lets a party read or change another household's values, opens a delivery outside its EMT, dispatches an order without a current grant, accepts a token that is forged, expired, meant for another audience or held by a revoked account, lets an account dispatch anything but its own power limit, bypass the signed wake-up or callback pinning, act on an unsigned event, or keep personal data after an erasure.
- The published site, where it misstates a security property of the code.

## Not in scope

- **A running installation.** imsys is software an operator runs; this project runs none. Send a vulnerability in an installation to its operator, and report it here as well if the cause is in this code.
- The lab fixtures as shipped: synthetic PKI, loopback-only simulators and published test vectors are deliberate.
- Findings that need a compromised host, a malicious database administrator or physical access, and volumetric denial of service.
- Vulnerabilities in a real gateway's or meter's firmware. Report those to its manufacturer.

## What happens next

| Step | Within |
| --- | --- |
| The report is acknowledged | 5 working days |
| A first assessment: in scope or not, and how severe | 14 days |
| A fix is published, or a reason why not and a date | 90 days |

A confirmed vulnerability is fixed on `main` and published as a GitHub Security Advisory with the affected versions and the fix. The reporter is credited unless they ask not to be. Only the latest release and `main` receive fixes.

## Good faith

Research that follows this policy, avoids harm to people's data and devices, and allows a reasonable time to fix before disclosure is welcome. Test only against your own installation and devices.
