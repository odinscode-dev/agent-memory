-- Changes to a list's title, description or rules are logged as `edited`.
alter table task_log drop constraint task_log_kind_check;
alter table task_log add constraint task_log_kind_check
    check (kind in ('created', 'added', 'started', 'resumed', 'done', 'needs_input',
                    'failed', 'answered', 'note', 'closed', 'edited'));
