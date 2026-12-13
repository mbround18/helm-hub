-- Partitions created by up.sql hold data and are kept; only the function goes.
DROP FUNCTION IF EXISTS public.ensure_time_partitions(DATE, DATE);
