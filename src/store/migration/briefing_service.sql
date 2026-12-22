-- The registered speech service a line was asked of; none where its voice speaks it.
ALTER TABLE "voice_syntheses" ADD COLUMN "service" bigint;
