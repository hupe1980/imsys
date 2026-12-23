+++
title = "Smart meter rollout quota report (§ 45 MsbG)"
description = "Check a metering point operator's rollout against every quota of § 45(1) MsbG as in force from 2027: plants, § 14a devices and consumers."
weight = 17
+++

`gwad quota` compares the metering locations you must equip with the gateways and control paths the desk knows, for each of the rollout quotas in § 45(1) sentence 1 MsbG as amended from 2027-01-01 ([BGBl. 2026 I Nr. 426](https://www.recht.bund.de/bgbl/1/2026/426/VO.html), Art. 4).

## Describe your portfolio

The law counts metering locations (*Messstellen*), and which are due depends on your contracts. List them in a file:

```json
{"locations": [
  {"metering_point": "DE0001234567890123456789012345678", "due_since": "2027-02-01",
   "plant": {"watts": 9800, "commissioned": "2027-01-20"}},
  {"metering_point": "DE0001234567890123456789012345679", "due_since": "2025-06-01",
   "annual_kwh": 7200, "controllable": true}
]}
```

| Field | Means |
| --- | --- |
| `due_since` | The day from which the location must be equipped |
| `plant` | Installed power in watts and commissioning day of the plant |
| `annual_kwh` | Yearly consumption |
| `controllable` | A § 14a agreement covers a device here |

Each location needs a plant, a consumption or `controllable`. One with both a plant and a consumption counts in both groups.

## Run the report

```sh
gwad quota portfolio.json          # one line per quota
gwad quota portfolio.json --json   # also lists the missing locations
```

`status` is `met`, `open` before the deadline, `missed` after it, or `none-due`. Shares are rounded down, so a missed quota never reads as met. The desk stores nothing of the file.

## What counts as equipped

- The location has an active gateway in the desk, bound with `gwad installation set`.
- Plants and § 14a devices also need a [control path](../limits/#record-the-site) (§ 29(1) MsbG).
- A plant with a recorded zero feed-in needs no control path (§ 29(5) MsbG).

The 2027 amendment lowers the plant threshold from 7 to 2 kW. A plant above 2 and up to 7 kW that was built before 2027 can fall into the quota for newly due plants and into the one by commissioning date. The report counts it wherever your `due_since` and `commissioned` place it. Settle the date with your legal advisers.

The report is a working aid, not the notification to the Bundesnetzagentur.
