-- Which agent session wrote a log line, so that progress can be told apart per session.
alter table task_log add column session text;
