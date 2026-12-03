-- Skills: versioned folders of files, global (project is null) or bound to a project.
create table skills (
    id          uuid primary key,
    project     text,
    name        text not null,
    description text not null,
    version     integer not null default 1,
    -- [{path, content, base64, executable}]
    files       jsonb not null,
    hash        text not null,
    author      text not null,
    created_at  timestamptz not null default now(),
    updated_at  timestamptz not null default now(),
    removed_at  timestamptz,
    embedding   vector(1024) not null,
    search      tsvector generated always as (
                    to_tsvector('simple', name || ' ' || description)) stored,
    unique nulls not distinct (project, name)
);

create index skills_embedding on skills using hnsw (embedding vector_cosine_ops);
create index skills_search on skills using gin (search);

-- Previous versions of a skill, append-only.
create table skill_versions (
    skill_id    uuid not null references skills (id) on delete cascade,
    version     integer not null,
    description text not null,
    files       jsonb not null,
    hash        text not null,
    author      text not null,
    changed_at  timestamptz not null,
    primary key (skill_id, version)
);
