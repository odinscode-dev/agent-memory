-- Task lists of a project: one description and one set of rules for many tasks, worked through
-- by agents one after the other.
create table task_lists (
    id                  uuid primary key,
    project             text not null,
    name                text not null,
    title               text not null,
    description         text not null default '',
    rules               text not null default '',
    -- Keep agents working until the list is through.
    autopilot           boolean not null default true,
    status              text not null default 'open' check (status in ('open', 'closed')),
    -- Raised whenever description or rules change, so that sessions get them again.
    description_version integer not null default 1,
    report              text,
    created_by          text not null,
    created_at          timestamptz not null default now(),
    closed_at           timestamptz,
    unique (project, name)
);

create table tasks (
    id             uuid primary key,
    list_id        uuid not null references task_lists (id) on delete cascade,
    position       integer not null,
    ref            text not null,
    title          text not null,
    body           text not null default '',
    criteria       text[] not null default '{}',
    -- Ids of tasks of the same list that must be done first.
    depends_on     uuid[] not null default '{}',
    status         text not null default 'open'
                   check (status in ('open', 'in_progress', 'done', 'needs_input', 'failed')),
    note           text not null default '',
    answer         text not null default '',
    result         text not null default '',
    evidence       text[] not null default '{}',
    claimed_by     text,
    lease_until    timestamptz,
    started_at     timestamptz,
    finished_at    timestamptz,
    worked_seconds bigint not null default 0,
    updated_at     timestamptz not null default now(),
    unique (list_id, ref),
    unique (list_id, position)
);

create index tasks_next on tasks (list_id, status, position);
create index tasks_claimed_by on tasks (claimed_by) where claimed_by is not null;

create table task_log (
    id      bigint generated always as identity primary key,
    list_id uuid not null references task_lists (id) on delete cascade,
    task_id uuid references tasks (id) on delete cascade,
    at      timestamptz not null default now(),
    kind    text not null
            check (kind in ('created', 'added', 'started', 'resumed', 'done', 'needs_input',
                            'failed', 'answered', 'note', 'closed')),
    text    text not null,
    author  text not null
);

create index task_log_list on task_log (list_id, at);

-- Which version of a list's description each session has been given.
create table task_list_readers (
    list_id uuid not null references task_lists (id) on delete cascade,
    session text not null,
    version integer not null,
    primary key (list_id, session)
);
