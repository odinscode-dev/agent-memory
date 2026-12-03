-- Last moment the session holding a task was seen working on it. Worked time grows by the gap
-- to the next sign of activity when that gap is short.
alter table tasks add column active_at timestamptz;
