-- Tenants keep the data of different users apart on one server. Every row belongs to exactly one
-- tenant; names of entries, projects, task lists, skills and code graphs are unique per tenant.
create table tenants (
    id         uuid primary key,
    name       text not null unique,
    created_at timestamptz not null default now()
);

-- Everything stored before tenants existed belongs to the first tenant.
insert into tenants (id, name) values ('00000000-0000-0000-0000-000000000001', 'odin');

alter table entries add column tenant_id uuid references tenants (id);
alter table relations add column tenant_id uuid references tenants (id);
alter table sessions add column tenant_id uuid references tenants (id);
alter table task_lists add column tenant_id uuid references tenants (id);
alter table code_graphs add column tenant_id uuid references tenants (id);
alter table code_nodes add column tenant_id uuid;
alter table code_edges add column tenant_id uuid;
alter table condense_requests add column tenant_id uuid references tenants (id);
alter table skills add column tenant_id uuid references tenants (id);
alter table clients add column tenant_id uuid references tenants (id);

update entries set tenant_id = '00000000-0000-0000-0000-000000000001';
update relations set tenant_id = '00000000-0000-0000-0000-000000000001';
update sessions set tenant_id = '00000000-0000-0000-0000-000000000001';
update task_lists set tenant_id = '00000000-0000-0000-0000-000000000001';
update code_graphs set tenant_id = '00000000-0000-0000-0000-000000000001';
update code_nodes set tenant_id = '00000000-0000-0000-0000-000000000001';
update code_edges set tenant_id = '00000000-0000-0000-0000-000000000001';
update condense_requests set tenant_id = '00000000-0000-0000-0000-000000000001';
update skills set tenant_id = '00000000-0000-0000-0000-000000000001';
update clients set tenant_id = '00000000-0000-0000-0000-000000000001';

alter table entries alter column tenant_id set not null;
alter table relations alter column tenant_id set not null;
alter table sessions alter column tenant_id set not null;
alter table task_lists alter column tenant_id set not null;
alter table code_graphs alter column tenant_id set not null;
alter table code_nodes alter column tenant_id set not null;
alter table code_edges alter column tenant_id set not null;
alter table condense_requests alter column tenant_id set not null;
alter table skills alter column tenant_id set not null;
alter table clients alter column tenant_id set not null;

-- Entries: paths are unique per tenant, and relations only join entries of the same tenant.
alter table entries drop constraint entries_path_key;
alter table entries add constraint entries_tenant_path_key unique (tenant_id, path);
alter table entries add constraint entries_tenant_id_key unique (tenant_id, id);
drop index entries_project_kind;
create index entries_project_kind on entries (tenant_id, project, kind);
drop index entries_path_prefix;
create index entries_path_prefix on entries (tenant_id, path text_pattern_ops);

alter table relations
    add constraint relations_from_tenant foreign key (tenant_id, from_id)
        references entries (tenant_id, id) on delete cascade,
    add constraint relations_to_tenant foreign key (tenant_id, to_id)
        references entries (tenant_id, id) on delete cascade;

-- Sessions: ids come from the agents, so two tenants may report the same one.
alter table sessions drop constraint sessions_pkey;
alter table sessions add primary key (tenant_id, id);
drop index sessions_project;
create index sessions_project on sessions (tenant_id, project, started_at desc);

alter table task_lists drop constraint task_lists_project_name_key;
alter table task_lists add constraint task_lists_tenant_project_name_key
    unique (tenant_id, project, name);

-- Code graphs: one per project and tenant. Nodes and edges carry the tenant of their graph.
alter table code_nodes drop constraint code_nodes_project_fkey;
alter table code_edges drop constraint code_edges_project_fkey;
alter table code_graphs drop constraint code_graphs_pkey;
alter table code_graphs add primary key (tenant_id, project);

alter table code_nodes drop constraint code_nodes_pkey;
alter table code_nodes add primary key (tenant_id, project, id);
alter table code_nodes add constraint code_nodes_graph foreign key (tenant_id, project)
    references code_graphs (tenant_id, project) on delete cascade;
drop index code_nodes_file;
create index code_nodes_file on code_nodes (tenant_id, project, source_file);
drop index code_nodes_label;
create index code_nodes_label on code_nodes (tenant_id, project, lower(label));
drop index code_nodes_pending;
create index code_nodes_pending on code_nodes (tenant_id, project) where embedding is null;

alter table code_edges drop constraint code_edges_pkey;
alter table code_edges add primary key (tenant_id, project, source, target, relation);
alter table code_edges add constraint code_edges_graph foreign key (tenant_id, project)
    references code_graphs (tenant_id, project) on delete cascade;
drop index code_edges_target;
create index code_edges_target on code_edges (tenant_id, project, target);

drop index condense_requests_requested;
create index condense_requests_requested on condense_requests (tenant_id, requested_at desc);

alter table skills drop constraint skills_project_name_key;
alter table skills add constraint skills_tenant_project_name_key
    unique nulls not distinct (tenant_id, project, name);

create index clients_tenant on clients (tenant_id);

-- A client acts for its tenant as `member`; an `admin` may also manage tenants and clients and
-- see operational views, but never the content of other tenants.
alter table clients add column role text not null default 'member'
    check (role in ('admin', 'member'));
update clients set role = 'admin';
