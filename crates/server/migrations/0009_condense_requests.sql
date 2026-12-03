-- Condensing asked for in the web interface and carried out by the local CLI.
create table condense_requests (
    id            uuid primary key,
    project       text,
    status        text not null default 'waiting'
                  check (status in ('waiting', 'running', 'done', 'failed', 'expired')),
    requested_by  text not null,
    requested_at  timestamptz not null default now(),
    started_at    timestamptz,
    finished_at   timestamptz,
    runner        text,
    sessions      integer not null default 0,
    entries       integer not null default 0,
    error         text
);

create index condense_requests_requested on condense_requests (requested_at desc);
