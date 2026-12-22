# The store

Everything the engine keeps stands in its own database and in its own folder under the data root, `voice/`,
and nowhere else. No other unit reads them; they reach what is in them through the API
(`docs/boundary-api.md`).

## The database

- **A PostgreSQL database of the engine's own,** at the address the settings' `database` names, read and
  written through sea-orm. The service runs the migrations as it starts.
- **The node scripts** read and write the same tables, at the same address, through the
  settings file the service reads.

### `voices`

One row per voice.

| Column | What it holds |
|---|---|
| `name` | the voice's name, the key |
| `language` | the language its lines are spoken in, as the language data names it |
| `checkpoint` | its folder, as a name under the voices folder; its `voice.toml` says its engine (`docs/voice-plan.md`, 「The voices」) |
| `reference` | a retired VoxCPM2 voice's reference clip, as a name under the voices folder (`reference/<key>.wav`); empty for a voice that speaks with none, as every served voice does |
| `cfg` | a retired VoxCPM2 voice's guidance; not read for a served voice |
| `steps` | a retired VoxCPM2 voice's diffusion steps per patch; not read for a served voice |
| `current` | 1 for the one current voice, 0 for every other; at most one row is current |
| `set_at` | when the row was last written, in epoch seconds |
| `style` | a retired voice's delivery instruction, empty for none; not read for a served voice |
| `seed` | a retired voice's seed; not read for a served voice |
| `by_sentence` | 1 where a retired voice spoke a line a sentence at a time; not read for a served voice |
| `prompt_clip`, `prompt_words` | a retired VoxCPM2 voice's Korean continuation prompt: a clip in its own directory and the words it says, both empty for none |
| `prompt_en_clip`, `prompt_en_words` | its English continuation prompt, the same way |

### `voice_names`

One row per spelling whose reading is settled: the agreed readings the mechanical conversion makes a line's spoken
words with (`docs/voice-plan.md`, 「How names are said」). Its owner and its callers write it, through
`PUT /voice-names/{written}` and `scripts/voice-names.ts`.

| Column | What it holds |
|---|---|
| `written` | the spelling, matched whatever its case, the key |
| `ko` | what a Korean line says in its place, empty to leave it as written |
| `en` | what an English line says in its place, empty to leave it as written |
| `set_at` | when the row was last written |

### `voice_name_seeds`

One row per seed spelling of `data/ko/voice-names.toml` the table was once given: `written`, the key, and `seeded_at`,
when. A seed with a row here is never given again, so a row its owner took off the table stays off, and a seed added to
the data file reaches a table that stands.

| Column | What it holds |
|---|---|
| `written` | the seed's spelling, matched whatever its case, the key |
| `seeded_at` | when the seed was given to the table, in epoch seconds |

The table is given its seeds as the service starts: each seed with no row here is written to `voice_names` once, where
`voice_names` holds no row of that spelling, and recorded here. The seeds a table was given before this table stood are
recorded from it when the migration runs.

### `voice_nodes`

The voice node list: the nodes whose speech server speaks a line (`docs/voice-plan.md`, 「The voice nodes」).

| Column | What it holds |
|---|---|
| `name` | a node, by its name in the node service's list, the key |
| `position` | its place in the list |
| `added_at` | when it was put on the list |

It starts empty. The card arbiter changes it through the voice's adapter; nothing else keeps a list of voice
nodes.

### `voice_briefings`

One row per briefing (`docs/boundary-api.md`, 「Briefings」), the rows kept from before the engine spoke
briefings among them.

| Column | What it holds |
|---|---|
| `run_id` | the briefing's id, the key |
| `chat_id` | the room it was spoken for, as its caller numbers it |
| `message_id` | the line it speaks; null while it awaits one, or where it was let go without one |
| `kind` | `summary`, `full` or `speech` |
| `title` | a summary's title; null where none was given |
| `synthesis_id` | the synthesis that spoke it; null on a row the engine did not speak |
| `plays` | 1 where a listener plays it by itself, 0 where it does not |
| `awaits_line` | 1 while a summary or a speech awaits its line, 0 otherwise |
| `voice_message_id` | the voice message a row from before the engine spoke briefings went out as; null on every other |
| `sent_at` | when it ended done, in epoch milliseconds |
| `seconds` | how long its sound runs, once it is done |
| `sound_path` | its sound's place under the data root, once it is done; a row the engine did not speak keeps the place it was given |
| `started_at` | when it was taken in, in epoch milliseconds |
| `finished_at` | when it ended, done, failed or stopped |

### `voice_syntheses`

One row per text handed to the engine.

| Column | What it holds |
|---|---|
| `id` | the synthesis's id, the key |
| `voice_name` | the voice it is spoken in |
| `text` | the written words |
| `spoken` | the words the voice says, given by the caller or converted; null until they stand |
| `language` | the language the line is said in, `ko` or `en`; null on a row taken in before lines named one, which is said in its voice's |
| `emotion` | the emotion it was asked for; null where none was |
| `key` | the caller's key for the line (`docs/boundary-api.md`, 「Syntheses」); null where none was given. No two rows that have not failed hold one key |
| `asked_by` | who the caller said asks the line (`docs/boundary-api.md`, 「Conventions」), kept as given; null where none was named |
| `state` | `waiting`, `speaking`, `done`, `failed` or `stopped` |
| `failure` | why a `failed` row ended, an English sentence naming the node, the stage and the clock where one of them ended it, or `its reason was not kept` where the engine never held one; null on every other |
| `converted` | the line the mechanical conversion gave back; null until it ran |
| `changed` | the conversion's list of what it changed, each as the word the line wrote, the word put in and the rule that said them, as JSON; null until it ran, empty where it changed nothing |
| `left_words` | the conversion's list of what it left, each as the word whole and the reason it was left, as JSON; null until it ran, empty where it left nothing |
| `corrected` | what a review answered in place of a word the line stood on, kept on rows made before the review was retired; no line writes it now |
| `found` | what the check found in the conversion's own words, the English sentence naming the word it failed on and what that word holds, the line spoken all the same; null where it found nothing |
| `spoken_from` | where the spoken words came from: `code` where the conversion's own words were spoken, `caller` where the caller wrote them; null until they stand, and on rows made before the review was retired that a model mended |
| `duration_ms` | the sound's length once it is done; null before |
| `sound_at` | when the first sound stood, in epoch milliseconds; null before |
| `timings` | what each stage took up to the first sound, as JSON; null before |
| `created_at` | when it was taken in, in epoch milliseconds |
| `service` | the registered speech service the line was asked of; null where its voice speaks it |

- **The row keeps what each stage of a line gave,** so a word the room heard said wrongly is traced to the stage
  that said it. `text` is the script the words were given as; `converted`, `changed` and `left_words` are what the
  conversion made of it and what it could not say; `found` is what the check found in the converted words; and
  `spoken_from` names the stage the words came from. The conversion's part is kept as the line is taken in. Every one of them is the engine's own record: none is answered to a caller, and the
  member a synthesis answers with and the event that ends it hold none of them (`docs/boundary-api.md`,
  「The spoken words」).
- **The words the conversion left stand in `left_words`,** since `left` alone is a word the database reserves.
- **A stage that did not run leaves its column null,** which is what tells a reader of the row that the line never
  reached it; an empty list is a stage that ran and had nothing to say.

A row's `state` moves as the boundary's state machine says (`docs/boundary-api.md`, 「Its states」):

```mermaid
flowchart TD
  W[waiting] -->|card granted| S[speaking]
  S -->|the node's arbiter gives no place| W
  S -->|sound kept| D[done]
  W -->|refused, caller's clock| F[failed]
  S -->|node's answer or progress clock, caller's clock| F
  W -->|its briefing stopped| X[stopped]
  S -->|its briefing stopped| X
```

- **Only `waiting` and `speaking` move;** `done`, `failed` and `stopped` are ends, and a write that would move an
  ended row leaves it as it stands.
- **A row moves to `failed` with its `failure` in the one write,** so no failed row stands without its reason.
- **The clocks that end a row are the engine's policy,** not columns: the caller's, the node's answer and the
  node's progress (`docs/boundary-api.md`, 「The clocks」). What a row waits on, and since when, is the running
  process's and is never written; a process that takes a row up names its wait again.

### `voice_transcriptions`

One row per set of sound files handed to the transcriber. The files are not kept, so a service starting sets every row
still `waiting` or `running` to `failed`.

| Column | What it holds |
|---|---|
| `id` | the transcription's id, the key |
| `language` | the language its files are spoken in |
| `state` | `waiting`, `running`, `done` or `failed` |
| `text` | what was heard, one file's words to a line; null until done |
| `created_at` | when it was taken in, in epoch milliseconds |

### `voice_encodings`

One row per recording encoded into a sound.

| Column | What it holds |
|---|---|
| `id` | the encoding's id, the key |
| `state` | `waiting`, `done` or `failed` |
| `from_wav` | the recording's path |
| `sound_path` | where the encoded sound was written; null before |
| `created_at` | when it was taken in, in epoch milliseconds |

### `voice_prints`

One row per person who consented to be told apart by voice (`docs/boundary-api.md`, 「Voice prints」). The print, the
sum of the unit speaker embeddings of their utterances, is held only as AES-256-GCM ciphertext; it is compared as the
unit vector of that sum.

| Column | What it holds |
|---|---|
| `key` | the key the person is kept under, the key; the voice knows no name |
| `model` | the speaker model the print was made with; a row made with another model than the policy's is read as no registration |
| `nonce` | the 12 random bytes the print was sealed under, new for every write |
| `sealed` | the sum's little-endian float32 values, sealed under the print key with the key and the model as associated data, so a row moved to another key or model does not open |
| `seconds` | how long the utterances the print is the sum of run |
| `count` | how many utterances the print is the sum of |
| `consent` | the version of the consent text the person was shown and agreed to |
| `consented_at` | when they consented, in epoch milliseconds; an addition to the print keeps it |
| `created_at` | when the row was first made, in epoch milliseconds |

- **The print key** is the SHA-256 of the token in the file the settings' `print_key_file` names. A row that does not
  open under it is read as no registration; deleting a row needs no key.
- **A row is the person's to delete,** through `DELETE /voiceprints/{key}`, whatever model made it; the print held in
  memory goes with it.

### `voice_hearing_corrections`

One row per word or phrase the transcriber is known to mishear, with what was said (`docs/boundary-api.md`,
「Hearing corrections」). It starts empty and is filled only as the service is used.

| Column | What it holds |
|---|---|
| `heard` | the words as the transcriber writes them, matched whatever their case, the key |
| `meant` | the words that were said |
| `hits` | how many hearings the row has corrected |
| `created_at` | when the row was first made, in epoch milliseconds |
| `last_hit_at` | when it last corrected a hearing, in epoch milliseconds; null until it has |

Writing a row over changes `meant` alone: its count and its moments are kept.

### `voice_speech_services`

One row per registered hearing or speech service (`docs/boundary-api.md`, 「Speech services」). No key stands here.

| Column | What it holds |
|---|---|
| `id` | the service's number, the key; never given twice |
| `kind` | `hearing` or `speech` |
| `provider` | the key of the form it was registered by |
| `label` | its name as people see it |
| `address` | the service's base address |
| `model` | the model it is asked for |
| `voice` | the voice a speech service speaks in; null on a hearing service |
| `owner` | the account that registered it for itself; null on the platform's |
| `everyone` | whether everyone may use a platform service |
| `created_at`, `changed_at` | when it was registered and last changed, in epoch milliseconds |

### `voice_events`

The events the service publishes, for a reader resuming.

| Column | What it holds |
|---|---|
| `id` | the event number, the key |
| `kind` | the event's kind |
| `at` | when it happened, in epoch milliseconds |
| `data` | the member, as the event's data answers it |

The last 1,000 events are kept; every write past them lets the oldest go.

## The migrations

- **The schema starts at the 1.0.0 baseline,** one migration that creates the `citext` extension where it is
  missing and makes every table with its indexes, column for column in the shape the rows read in. Every later
  change to the schema is a migration after it. Its record stands in `voice_migrations`, so the database may be
  shared with another service's tables.
- **An install from before 1.0.0 is taken as it stands.** A database whose record names every migration of the
  last release before 1.0.0, and nothing else, already holds the baseline's schema: the record is rewritten to
  name the baseline alone, in one transaction, and no table and no row is touched. A database whose record
  names only part of them is refused, with the migration it stopped at; it is brought to the last release
  before 1.0.0 by that release first.
- **A table's `rowid`** is the identity the rows already kept carry; nothing reads it.

## The folder

Under the data root's `voice/`:

| Place | What it holds |
|---|---|
| `voices/` | the installed voices, a folder per checkpoint, and `reference/`, the retired voices' clips |
| `syntheses/` | a synthesis's sound, one `<id>.ogg` each, OGG/Opus |
| `encodings/` | an encoding's sound, one `<id>.ogg` each, OGG/Opus |
| `demands/` | the ledger of the demands of the arbiter's master the service holds, one empty file each, named by the demand's id: written as it is asked, removed once the master answers its give-back or answers `404` for its id, and every one left given back as the service starts, with every demand of a `voice:speech:` work key the master holds |
| `speech-voices/` | the speech server's voices, a folder per voice, which every voice node's copy is pushed from |
| `speech.token` | the bearer token every speech server checks, `0600` |
| `studio/` | the script studio's data root where the settings name no other (`docs/script-studio.md`) |
| `voice-lines/` | the training lines' files (`docs/voice-lines.md`) |

Nothing here is committed and no test writes it.
