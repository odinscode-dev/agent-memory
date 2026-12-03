-- Sessions whose transcript cannot be condensed, such as one left on another machine, can be
-- set aside; they no longer count as open.
alter table sessions add column discarded_at timestamptz;

-- What a finished condense run wants the user to know, such as sessions it skipped.
alter table condense_requests add column note text;
