# Fixtures

`wan-api-*.xml` are the published examples of the BSI WAN-API 2.0.0, copied byte for byte from `https://wan-api.smgw.biz/openapi.json` (SHA-256 `80f05c7439e41effc28dc4987a0a101d95b9102e4bd26d8a4707c4bcda882951`, read 2026-12-07):

| File | Operation | Example |
| --- | --- | --- |
| `wan-api-historic-request.xml` | `POST /smgw/cosem/ldevs/{taf15_id}.sm/objects/01005e31802f/methods/requestHistoricMeterReadings` (FA.DoReqExportHistoricMeterReadings) | request "XML-Beispiel" |
| `wan-api-on-demand-request.xml` | `PUT /smgw/cosem/ldevs/{taf15_id}.sm/objects/01005e31803b` (FA.DoOnDemandDelivery) | request "XML-Beispiel" |
| `wan-api-error.xml` | the same `PUT` | response `400` "XML-Beispiel" (FNN.16004.1) |
| `wan-api-time-sync.xml` | `GET …/objects/01005e31803a` (FA.ReadTimeSyncStatus) | response `200` "XML-Beispiel_1" |
| `wan-api-security-module.xml` | `GET …/objects/01005e3180a2` (FA.ReadSecmodState) | response `200` "XML-Beispiel" |
| `wan-api-firmware-update.xml` | `GET …/objects/01005e3180a1` (FA.ReadFwUpdateConfig) | response `200` "XML-Beispiel.1" |
| `wan-api-meters.xml` | `GET …/objects/01005e3180ab` (FA.ListIdentifiedMeters) | response `200` "XML-Beispiel.1" |
| `wan-api-system-log.xml` | `GET …/objects/0000636201ff` (FA.ExportSysLog) | response `200` "XML-Beispiel_1" |
| `wan-api-calibration-log.xml` | `GET …/objects/0000636202ff` (FA.ExportCalLog) | response `200` "XML-Beispiel_1" |

`device-info.json` records the provenance of the device-information case; `device-info-synthetic.xml` is a synthetic variant of it.
