-- The voice prints of the people who consented to be told apart by voice, each sealed with the service's print key
-- (docs/store.md, `voice_prints`). The table starts empty: nobody has consented before it stands.

CREATE TABLE public.voice_prints (
    key text NOT NULL,
    model text NOT NULL,
    nonce bytea NOT NULL,
    sealed bytea NOT NULL,
    seconds double precision NOT NULL,
    consent text NOT NULL,
    consented_at bigint NOT NULL,
    created_at bigint NOT NULL
);

ALTER TABLE ONLY public.voice_prints
    ADD CONSTRAINT voice_prints_pkey PRIMARY KEY (key);
