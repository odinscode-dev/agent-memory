-- Graphs uploaded outside the index window wait as `queued` until the window opens or someone
-- asks for indexing.
alter table code_graphs drop constraint code_graphs_status_check;
alter table code_graphs
    add constraint code_graphs_status_check
    check (status in ('queued', 'indexing', 'ready', 'failed'));
