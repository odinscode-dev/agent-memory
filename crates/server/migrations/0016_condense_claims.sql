-- A session is condensed by one run at a time.
alter table sessions
    add column condensing_by text,
    add column condensing_until timestamptz;
