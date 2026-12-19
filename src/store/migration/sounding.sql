-- When a synthesis's first sound stood, and how long each stage took to reach it (docs/store.md, `voice_syntheses`).
-- Both are null until the first sound stands.

ALTER TABLE public.voice_syntheses
    ADD COLUMN sound_at bigint,
    ADD COLUMN timings text;
