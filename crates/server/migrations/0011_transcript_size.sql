-- Size of the transcript when the client last reported on the session. A session stays open
-- while less of it is condensed, even if it ended while condensing ran.
alter table sessions add column transcript_bytes bigint;
