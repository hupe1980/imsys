-- Run once on a restored gwad database, before gwad serves it.
--
-- Event ids derive from these sequences (order-<id>-accepted,
-- metering-point-erased-<n>, erasure-confirmed-<n>). A restore rewinds them, and
-- consumers deduplicate on source and id, so a reused id would silently drop a
-- new fact. Moving each a million past its restored value clears anything the
-- desk issued between the backup and the failure.
BEGIN;
SELECT setval(pg_get_serial_sequence('gwad.jobs', 'id'),
              (SELECT coalesce(max(id), 0) FROM gwad.jobs) + 1000000);
SELECT setval('gwad.erasures',
              (SELECT last_value FROM gwad.erasures) + 1000000);
SELECT setval(pg_get_serial_sequence('gwad.inbox', 'seq'),
              (SELECT coalesce(max(seq), 0) FROM gwad.inbox) + 1000000);
SELECT setval(pg_get_serial_sequence('gwad.outbox', 'seq'),
              (SELECT coalesce(max(seq), 0) FROM gwad.outbox) + 1000000);
COMMIT;
