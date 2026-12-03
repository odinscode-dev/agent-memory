-- How much of the transcript (in bytes) has been condensed, so that a session that goes on can be
-- condensed again from where the last run stopped.
alter table sessions add column condensed_bytes bigint not null default 0;
