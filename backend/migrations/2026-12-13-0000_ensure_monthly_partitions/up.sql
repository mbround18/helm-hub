-- audit_logs and downloads are RANGE-partitioned by month on created_at, but
-- only the 2026-05 partitions were ever created, so every insert after
-- 2026-06-01 failed. This adds an idempotent maintenance function, used here
-- and by the backend at startup and daily afterwards.
--
-- There is deliberately no DEFAULT partition: once a default partition holds
-- rows in some month's range, creating that month's partition fails.

CREATE OR REPLACE FUNCTION public.ensure_time_partitions(from_month DATE, through_month DATE)
RETURNS INTEGER
LANGUAGE plpgsql
-- Bounds are written as dates; pin the zone so every replica and every
-- session computes identical bounds.
SET TimeZone = 'UTC'
-- Creating a partition locks the parent; don't stall behind a long writer.
SET lock_timeout = '10s'
AS $$
DECLARE
    parent      TEXT;
    month_start DATE;
    last_month  DATE := date_trunc('month', through_month::timestamp)::date;
    part_name   TEXT;
    created     INTEGER := 0;
BEGIN
    -- Several replicas run this at once. The loser returns -1 instead of
    -- waiting; the winner creates everything. Released at transaction end.
    IF NOT pg_try_advisory_xact_lock(hashtext('helm_hub.ensure_time_partitions')) THEN
        RETURN -1;
    END IF;

    FOREACH parent IN ARRAY ARRAY['audit_logs', 'downloads'] LOOP
        month_start := date_trunc('month', from_month::timestamp)::date;
        WHILE month_start <= last_month LOOP
            part_name := format('%s_y%sm%s', parent,
                                to_char(month_start, 'YYYY'), to_char(month_start, 'MM'));
            IF to_regclass(format('public.%I', part_name)) IS NULL THEN
                BEGIN
                    EXECUTE format(
                        'CREATE TABLE public.%I PARTITION OF public.%I FOR VALUES FROM (%L) TO (%L)',
                        part_name, parent, month_start, (month_start + INTERVAL '1 month')::date);
                    created := created + 1;
                EXCEPTION WHEN invalid_object_definition THEN
                    -- Another partition (under some other name) already covers
                    -- this month. That's fine: the range is routable.
                    RAISE NOTICE 'ensure_time_partitions: skipping %: %', part_name, SQLERRM;
                END;
            END IF;
            month_start := (month_start + INTERVAL '1 month')::date;
        END LOOP;
    END LOOP;

    RETURN created;
END;
$$;

-- Unlike the runtime path, the migration waits for the lock so that the
-- partitions exist when it commits.
SELECT pg_advisory_xact_lock(hashtext('helm_hub.ensure_time_partitions'));
SELECT public.ensure_time_partitions(
    DATE '2026-05-01',
    (date_trunc('month', now() AT TIME ZONE 'UTC') + INTERVAL '3 months')::date
);
