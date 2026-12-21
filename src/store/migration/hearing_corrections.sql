-- What the transcriber is known to mishear and the words that were said, learned as the service is used
-- (docs/store.md, `voice_hearing_corrections`). The table starts empty.

CREATE TABLE public.voice_hearing_corrections (
    heard public.citext NOT NULL,
    meant text NOT NULL,
    hits bigint DEFAULT 0 NOT NULL,
    created_at bigint NOT NULL,
    last_hit_at bigint
);

ALTER TABLE ONLY public.voice_hearing_corrections
    ADD CONSTRAINT voice_hearing_corrections_pkey PRIMARY KEY (heard);
