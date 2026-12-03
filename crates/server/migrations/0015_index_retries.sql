-- Failed embedding runs are tried again a limited number of times.
alter table code_graphs
    add column failures integer not null default 0,
    add column failed_at timestamptz;
