-- The client that recorded a session. Only that client may change or condense it; sessions
-- recorded before owners were kept are adopted by the next client that writes them.
alter table sessions add column client text;
