create extension if not exists vector;

-- One entry is one self-contained thing: a decision, a fact, a rule, a working state ...
create table entries (
    id          uuid primary key,
    project     text not null,
    path        text not null unique,
    kind        text not null
                check (kind in ('decision', 'fact', 'rule', 'note', 'skill', 'session', 'state')),
    summary     text not null,
    overview    text,
    body        text not null default '',
    tags        text[] not null default '{}',
    valid_until timestamptz,
    extra       jsonb not null default '{}',
    author      text not null,
    version     integer not null default 1,
    created_at  timestamptz not null default now(),
    updated_at  timestamptz not null default now()
);

create index entries_project_kind on entries (project, kind);
create index entries_path_prefix on entries (path text_pattern_ops);
create index entries_tags on entries using gin (tags);

-- Previous versions of an entry, append-only.
create table entry_versions (
    entry_id    uuid not null references entries (id) on delete cascade,
    version     integer not null,
    kind        text not null,
    summary     text not null,
    overview    text,
    body        text not null,
    tags        text[] not null,
    valid_until timestamptz,
    extra       jsonb not null,
    author      text not null,
    changed_at  timestamptz not null,
    primary key (entry_id, version)
);

-- Searchable pieces of an entry.
create table chunks (
    id        bigint generated always as identity primary key,
    entry_id  uuid not null references entries (id) on delete cascade,
    position  integer not null,
    content   text not null,
    embedding vector(1024) not null,
    search    tsvector generated always as (to_tsvector('german', content)) stored,
    unique (entry_id, position)
);

create index chunks_embedding on chunks using hnsw (embedding vector_cosine_ops);
create index chunks_search on chunks using gin (search);

create table relations (
    from_id    uuid not null references entries (id) on delete cascade,
    to_id      uuid not null references entries (id) on delete cascade,
    kind       text not null
               check (kind in ('supersedes', 'extends', 'derived_from', 'relates_to')),
    created_at timestamptz not null default now(),
    primary key (from_id, to_id, kind)
);

create index relations_to on relations (to_id, kind);

-- Agent sessions as reported by hooks; condensed_at stays empty until a session was condensed.
create table sessions (
    id              text primary key,
    project         text not null,
    agent           text not null,
    transcript_path text,
    started_at      timestamptz not null default now(),
    ended_at        timestamptz,
    end_reason      text,
    condensed_at    timestamptz
);

create index sessions_project on sessions (project, started_at desc);

-- API clients. Only a SHA-256 hash of each token is stored.
create table clients (
    id           uuid primary key,
    name         text not null unique,
    token_hash   bytea not null unique,
    created_at   timestamptz not null default now(),
    last_used_at timestamptz
);
