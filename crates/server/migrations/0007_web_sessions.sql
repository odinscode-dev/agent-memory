-- Browser sessions: created by signing in with a client token, carried in a cookie.
create table web_sessions (
    token_hash  bytea primary key,
    client_id   uuid not null references clients (id) on delete cascade,
    created_at  timestamptz not null default now(),
    expires_at  timestamptz not null
);

create index web_sessions_expires on web_sessions (expires_at);
