-- The hearing and speech services registered for a talk, a person's own or the platform's (docs/store.md,
-- `voice_speech_services`). No key stands here. An id is never given twice: a key's file is named by it.

CREATE TABLE public.voice_speech_services (
    id bigint GENERATED ALWAYS AS IDENTITY NOT NULL,
    kind text NOT NULL,
    provider text NOT NULL,
    label text NOT NULL,
    address text NOT NULL,
    model text NOT NULL,
    voice text,
    owner bigint,
    everyone boolean DEFAULT false NOT NULL,
    created_at bigint NOT NULL,
    changed_at bigint NOT NULL,
    CONSTRAINT voice_speech_services_kind CHECK (kind IN ('hearing', 'speech')),
    CONSTRAINT voice_speech_services_voice CHECK ((kind = 'speech') = (voice IS NOT NULL)),
    CONSTRAINT voice_speech_services_everyone CHECK (owner IS NULL OR NOT everyone)
);

ALTER TABLE ONLY public.voice_speech_services
    ADD CONSTRAINT voice_speech_services_pkey PRIMARY KEY (id);
