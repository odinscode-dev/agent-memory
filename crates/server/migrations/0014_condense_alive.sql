-- Last sign of life from the client running a condense request. A running request that stays
-- silent too long is given up as failed.
alter table condense_requests add column alive_at timestamptz;
