-- Code graphs built by Graphify, one per project, replaced on every upload.
create table code_graphs (
    project     text primary key,
    commit      text not null,
    node_count  integer not null,
    edge_count  integer not null,
    status      text not null check (status in ('indexing', 'ready', 'failed')),
    error       text,
    uploaded_by text not null,
    uploaded_at timestamptz not null default now(),
    indexed_at  timestamptz
);

create table code_nodes (
    project         text not null references code_graphs (project) on delete cascade,
    id              text not null,
    label           text not null,
    qualified       text not null,
    kind            text not null,
    source_file     text,
    source_location text,
    -- Identifier parts split into words, so that `iconFuelCan` is found by `fuel`.
    words           text not null,
    text_hash       bytea not null,
    -- Empty until the background indexer has embedded the node.
    embedding       vector(1024),
    search          tsvector generated always as (to_tsvector('simple', words)) stored,
    primary key (project, id)
);

create index code_nodes_file on code_nodes (project, source_file);
create index code_nodes_label on code_nodes (project, lower(label));
create index code_nodes_pending on code_nodes (project) where embedding is null;
create index code_nodes_embedding on code_nodes using hnsw (embedding vector_cosine_ops);
create index code_nodes_search on code_nodes using gin (search);

-- Edges point from source to target: a file contains a symbol, a caller calls a callee.
create table code_edges (
    project  text not null references code_graphs (project) on delete cascade,
    source   text not null,
    target   text not null,
    relation text not null,
    primary key (project, source, target, relation)
);

create index code_edges_target on code_edges (project, target);

-- Entries can point at files or graph nodes they are about.
alter table entries add column code_refs text[] not null default '{}';
alter table entry_versions add column code_refs text[] not null default '{}';
create index entries_code_refs on entries using gin (code_refs);
