-- A condense request may be limited to one session of its project.
alter table condense_requests add column session text;
