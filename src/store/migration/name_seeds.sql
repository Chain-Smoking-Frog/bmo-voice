-- The seed names a table was given, kept by spelling so a seed is given once: a row the owner changed is kept, and
-- a seed the owner removed does not return (docs/store.md, `voice_name_seeds`). A table that already held rows was
-- seeded with the names this record starts from.

CREATE TABLE public.voice_name_seeds (
    written public.citext NOT NULL,
    seeded_at bigint NOT NULL
);

ALTER TABLE ONLY public.voice_name_seeds
    ADD CONSTRAINT voice_name_seeds_pkey PRIMARY KEY (written);

INSERT INTO public.voice_name_seeds (written, seeded_at)
SELECT spelling, EXTRACT(EPOCH FROM now())::bigint
FROM unnest(ARRAY[
    'git', 'GitHub', 'GitLab', 'Nuxt', 'SQLite', 'Job',
    '1월', '10월', '11월', '12월', '1일', '5일', '11일', '12일', '21일'
]) AS spelling
WHERE EXISTS (SELECT 1 FROM public.voice_names);
