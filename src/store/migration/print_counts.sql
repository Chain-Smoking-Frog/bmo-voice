-- How many utterances a voice print is the sum of (docs/store.md, `voice_prints`). A row made before holds one
-- unit embedding, which is a sum of one.

ALTER TABLE public.voice_prints
    ADD COLUMN count integer DEFAULT 1 NOT NULL;
