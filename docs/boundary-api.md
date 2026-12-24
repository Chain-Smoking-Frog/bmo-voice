# The voice engine's boundary

Every route this engine answers, its event stream, the calls it makes, its harness plugin, its hosted tool,
its command line and its settings. The engine is an upstream: a coding harness takes it as its first entry
point through its MCP server, with no console and no other unit running. The engine keeps briefings, each a
line spoken for a room and kept with that room, its line and its moment, and tells its listeners when one is
spoken; when a briefing is spoken, and what it says, is its caller's decision, and speaking to listeners on a
schedule is a caller's work too.

`docs/openapi.json` is the contract: an OpenAPI 3.1 document written from the service's own types, stating
every route with its parameters, its body, its answers and the codes it can answer, the bodies' schemas, the
events under `x-events`, the harness plugin under `x-harness` and its tools under `x-tools`. `bmo-voice
openapi` prints it as the repository keeps it. A change to anything here changes this document and that one
in the same commit; it moves no version (「Versions」).

## Conventions

The common wire format and the API design rules are bmo-chat's `docs/conventions.md`; this engine keeps them.

- **Every route, `GET /health` among them, needs `Authorization: Bearer <token>`,** the token of the
  settings' token file or a unit's own key (「Who calls」); a missing bearer is answered 401 `unauthorized`,
  and a bearer the routes do not take 403 `forbidden`. A token file that holds nothing lets no caller in by it.
- **Bodies are JSON, both ways, with field names in camelCase.**
- **Times are integers of epoch milliseconds,** each field ending in `At`; spans end in `Ms` and counts in
  `Count`.
- **A failure** is a non-2xx answer whose body is `code`, a kebab-case code a caller matches on, and
  `error`, an English sentence for a log (「Codes」). A method and path no route answers is 404 `no-route`.
- **A list is a page,** `{"items": [...], "more": boolean}`. `more` says whether anything stands past the
  last item. A list takes `after`, the cursor its route states, and `limit`, 1 to 1,000 and 100 where
  absent.
- **A byte answer** is a member's `sound`, carries OGG/Opus, and honours `Range`. A line the
  speech servers speak stands at -16 LUFS with sample peaks at -2 dBFS at most (`docs/voice-plan.md`,
  「What the sound carries」).
- **The engine knows no agent, no owner and no worker.** Who a caller speaks for is its own business, and nothing
  the engine does turns on it past the door (「Who calls」). A briefing carries the room and the line its caller names, as the numbers the
  caller gives, which the engine keeps and matches on and never reads into. A line may carry `askedBy`, who its
  caller says asks it, an opaque name the engine keeps as given and never matches on, checks or reads into anything.

## Who calls

The service's token is let in to every route. Any other bearer is taken as a unit's own key and judged by the
account service `[units.web]` names (bmo-web's `docs/accounts.md`, 「Relations」), on the first segment of the
path:

| Asked | Route |
|---|---|
| `viewer` on `voice/health:root` | `GET /health` |
| `viewer` on `voice/route:<segment>` | every other `GET` and `HEAD` |
| `editor` on `voice/route:<segment>` | every other method |

A call that names a person in `Owner-Key` also asks that the unit holds `act_for` on `voice/user:<id>`; no
person holds a route. A key that holds less, or that the account service does not know, is 403 `forbidden`, and
a check the account service does not answer is 502 `access-unchecked`.

What the units may do is `relations.toml`, declared under the voice's own key,
`env/identity/voice.token`, at every start; the list replaces what the voice declared before. The script
studio's screen is served to anyone by its `public:anyone` line there.

The calls the voice makes of other units carry its key first. One refused with 401 or 403 is made once more
with the unit's token from the settings, and a call of the account service carries that token as its bearer and
the key in `Caller-Key`. The studio's sign-in carries the token alone, its route judging the name and the password
it is sent. The hosted tool is run by the tool host, so its calls, of the engine and of the receiver, carry
`env/identity/agency.token` first in the same way.

## Health

`GET /health` answers `ready`, `reason` (null while ready) and `version`. A service that answers has its
store open and migrated.

## Events

`GET /events` is the service's one stream, server-sent events, or a page of the same events to a reader
asking `Accept: application/json`.

| Event | Data |
|---|---|
| `synthesis.created` | the synthesis as `GET /syntheses/{synthesisId}` answers it, state `waiting` |
| `synthesis.sounding` | the synthesis, state `speaking`, with `soundAt` and `timings`: its first sound stands |
| `synthesis.ended` | the synthesis, state `done`, `failed` or `stopped` |
| `transcription.ended` | the transcription, state `done` or `failed` |
| `voice.changed` | a voice as `GET /voices/{voiceName}` answers it |
| `briefing.created` | the briefing as `GET /briefings/{briefingId}` answers it, state `waiting` |
| `briefing.sounding` | the briefing, state `speaking`, with `soundAt`: its synthesis's first sound stands |
| `briefing.ended` | the briefing, state `done`, `failed` or `stopped` |
| `briefing.changed` | the briefing, after its line was named or let go |
| `briefings.stopped` | `chatId`, the room whose briefings were stopped or null for every room, `kind`, the kind stopped or null for every kind, and `briefingIds`, those it stopped |

- **A frame's `event` is the kind,** its `id` the event number, a signed 64-bit integer that only grows,
  and its `data` is `{"id", "kind", "at", "data"}`, the inner `data` being the member.
- **Events run in the order of the changes they tell.** A change that is told is written and its event kept
  under one hold of the event log, so each event's member is as that change left it, and a change made after
  another is numbered after it: a briefing's `briefing.changed` comes after the `briefing.ended` of an end
  written before its line was named, and a stop's events after any end its lines kept first. A route that makes
  a change answers once its event is kept; a read of the member may show a change its event is a moment behind.
- **A reader resumes** with `Last-Event-ID` or `?after=`, and narrows with `kinds`, a comma-separated list.
  A stream asked with neither reads on from the newest event kept, the live ones only, and a page asked with
  neither starts at the oldest kept. The last
  1,000 events are kept; a resume from before them is answered 410 `gone`, and the reader reads the
  collections again.
- **A page** is read with `after` and `limit`.
- **A comment line every fifteen seconds** keeps a stream open. Every stream ends as the service is asked to stop,
  so a stop waits on no reader.

## Voices

| Route | Query | Answer |
|---|---|---|
| `GET /voices` | `after`, `limit` | a page of voices, in name order |
| `GET /voices/{voiceName}` | | one voice |

- **A voice:** `name` (its key), `language` (the language data's code for the language it speaks),
  `checkpoint` (where its weights stand), `engine` (the engine its folder's `voice.toml` names, `voxcpm2` for a
  folder that names none; a `voice.toml` that does not read is answered 500 `failed`, naming it), `served` (true where that engine is one the voice speaks, among the policy's `engines`),
  `emotions` (the emotions it may be asked to speak with) and `changedAt` (epoch milliseconds of its last change).
- **A voice with a `[reading]` table** (`docs/voice-plan.md`, 「A reading voice」) may sound different from one part to
  the next of a line with alerts (「Briefings」).
- **The cursor is the last voice's `name`.** A name no voice holds is answered 404 `not-found`.
- **The emotions are the engine's policy values** (`policy/voice.toml`, 「The policy」), the same for every
  voice, each one English word: `neutral`, `happy`, `sad`, `surprised`, `angry`, `sleepy`, `laughing`,
  `worried`, `hurt` and `straining`. A name in any other language, as any name outside them, is refused.

## Syntheses

| Route | Body or query | Answer |
|---|---|---|
| `POST /syntheses` | `voiceName`, `text`, `spoken?`, `language?`, `emotion?`, `style?`, `seed?`, `key?`, `askedBy?` | 201, the synthesis; 200, the one its `key` already names |
| `GET /syntheses/{synthesisId}` | | one synthesis |
| `GET /syntheses/{synthesisId}/sound` | | the sound, OGG/Opus, with `Range` once the synthesis is done; while it is being made, the whole sound from its start, on as it grows (「Hearing a line while it is made」) |

- **A synthesis:** `id`, `voiceName`, `text` (the written words), `spoken` (the words the voice says, null until
  they stand; 「The spoken words」), `emotion`, `key` (the caller's key, null where none was given), `askedBy`
  (who the caller said asks the line, null where it named none), `state`, `wait`, `waitingOn`, `failure`,
  `durationMs` (null until done), `soundAt` (epoch milliseconds its first sound stood, null until then), `timings`
  (what each stage took up to its first sound, null until then) and `createdAt`.
- **`timings` names each stage the road measured:** `queueMs`, `readMs`, `convertMs` and `firstMs` of the speech
  server, `cardWaitMs` and `nodeMs` of the engine's call to the node, `askedMs` from asking the speech API to its first
  sound, `readDevice` and `device` that read and converted its first piece, and `node` that made it; a stage the
  road did not measure is null.
- **A synthesis is answered at once;** the speaking runs apart, by the speech API its voice names
  (「A speech API」), and
  the caller reads the member again until its state is `done` or `failed`. `done` carries `durationMs`, the sound's length read from its Ogg pages; a sound whose length cannot be read fails
  the synthesis, naming its file.

### Hearing a line while it is made

- **The sound is written to its file as it comes,** and the synthesis is told `synthesis.sounding` at its first
  sound, its briefing `briefing.sounding` right after it, each carrying `soundAt`. A line is told sounding once.
- **While the line is made, either `sound` route answers 200 with the whole sound from its start,** ignoring
  `Range` and carrying no length, and goes on as the file grows until the sound is whole. A sound broken off, by a
  failure of the speech API or by a stop, cuts the read without ending its body, so no half a sound reads as a
  whole one, and the engine removes its file. Once it is done the routes answer as they always have.
- **A read that was cut is settled by the state.** `failed` and `stopped` are ends, and no sound comes. `speaking` is
  a line with alerts being made again without them, the rest of it not to be had either or its sound too long to be
  joined (「Briefings」), or for a moment one whose end is not written yet: its reader drops what it heard and reads
  `sound` again from its start, answered 404 until the new first sound stands and with the whole sound once the line
  is `done`, until it is answered or the state is an end. No second `synthesis.sounding` or `briefing.sounding` tells
  of it, and `soundAt` and `timings` stay those of the first. A read that came to its end is whole, whatever the state
  then says: a line whose encoder failed is `speaking` while the sound to be kept is made again, and its reader reads
  nothing again.

### Its states

```mermaid
flowchart TD
  T[taken in] --> W[waiting]
  W -->|speech API asked| S[speaking]
  S -->|sound kept| D[done]
  W -->|words not converted, caller gone| F[failed]
  S -->|API refused or silent, caller gone| F
  W -->|its briefing stopped| X[stopped]
  S -->|its briefing stopped| X
```

- **`waiting`:** taken in, its spoken words not yet converted.
- **`speaking`:** the line is asked of its speech API.
- **`done`:** its sound stands. **`failed`:** it ended without one, and `failure` says why.
  **`stopped`:** its briefing was stopped before it ended (「Briefings」); it has no sound and is never spoken again.
- **`done`, `failed` and `stopped` are ends:** a synthesis that reached one never moves again.

### What it waits on

- **`wait` says what a synthesis that has not ended waits on,** and is null on one that ended:
  - `on`: `words` while its spoken words are not yet converted, `speech` once the line is asked of its speech API; `demand`
    and `node` are members of the kind no synthesis waits on;
  - `node` and `demandId`: null, a synthesis holding no card of its own;
  - `since`: when the synthesis began to wait on what it waits on now.
- **`waitingOn` is an English sentence saying the same,** for a person or a log:
  - while its words are not yet converted, why the name table did not answer, which try of how many it was and how
    long the next is waited for (「How the engine derives the spoken words」);
  - once the line is asked of its speech API, that it is, with the API's address.
- **Both are this process's:** a synthesis taken up by a new process names its wait again as that process waits.
- **`state` and `wait` are answered as one:** a synthesis that has not ended is `speaking` while its `wait` is on
  `speech` and `waiting` while it is on `words`, in the same answer, whatever moment the read falls on.
- **`failure` is an English sentence saying why a `failed` synthesis ended,** naming the API's address
  where the API ended it, or `its reason was not kept` where the engine never held one; null on every
  other.

### The clocks

Three clocks end a synthesis that nothing else would end, and a fourth a call of a registered speech service. Their spans are the policy's (「The policy」), as is
`node_answer_seconds`, 60, within which each call made to reach a voice node answers: the node service's target for
it, and each command on the node's shell (「The speech API」, 「Voice servers」).

| Clock | Span | What it bounds | `failure` |
|---|---|---|---|
| the caller's | `caller_gone_seconds`, 120 | a synthesis taken in through `POST /syntheses` that its caller has not read for the span | its caller has gone, not having read it for the span |
| the speech answer's | `speech_answer_seconds`, 600 | a call of a speech API to its first sound, and each piece of the sound after it, for a whole line and for each part of a line with alerts alike | the API's address, and that it did not answer within the span; none for a part that never begins to be heard, whose words are asked again without alerts (「Briefings」) |
| a registered service's | `service_answer_seconds`, 10 | a call of a registered speech service to its words or first sound, and each piece of the sound after it (「Using a service」) | none; it ends a call, answered 502 `service-slow` |
| the name table's tries | `names_first_wait_seconds`, 5, doubled up to `names_longest_wait_seconds`, 300, over `names_tries`, 10 | a line whose voice name table did not answer when it was converted: the wait after each try that failed and how many tries fail before the line does (「How the engine derives the spoken words」) | that its spoken words could not be converted after so many tries, and why the last one failed |

- **A caller reads its synthesis** by `GET /syntheses/{synthesisId}`, by its sound, or by a `POST` naming its key;
  each read starts the caller's clock again. A synthesis taken in starts it, and so does one taken up as the
  service starts. A briefing's synthesis has no caller's clock: its caller is the room, and its end is the stop's
  (「Briefings」).
- **Nothing else bounds a synthesis.** A transcription's clocks are its own (「Transcriptions」).
- **A synthesis a clock ends** closes the call of its speech API, and is told as `synthesis.ended`,
  state `failed`, its `failure` saying which clock and why.

### What the journal says

- **The service writes a line to its journal for each synthesis** as it is taken in or taken up, each time it waits
  on its spoken words, as it is asked of its speech API, and
  as it ends `done`, `failed` or `stopped`. Each line opens with `voice: synthesis <id>`.
- **The line of its end says where it stood:** one a clock or its stop ends names what it waited for, its spoken
  words or its speech API.
- **The line of its taking in names the stage its spoken words came from,** where they already stand: its caller's own
  words, the rules' own words where the mechanical conversion settled every word of the line, or that its words are
  left to be converted.
- **No line of the journal carries the words** of a synthesis.

### Taking a synthesis in

- **`text` must hold something to say,** in at most 10,000 characters, and a `spoken` given holds at most 30,000;
  either longer is answered 400 `bad-request`. A `spoken` given that holds nothing, or that fails the check, is
  answered 422 `unconverted-run` (「The spoken words」). A voice no list holds is answered 404 `not-found`; a voice
  that is not served is answered 422 `retired-voice`; an `emotion` outside the voice's is answered 422
  `unknown-emotion`. `style` and `seed` are taken and not used: a speech API takes neither.
- **A line is spoken on its converted words from the moment it is taken in.** Where the caller gave no `spoken`, the
  converted words, white space around them trimmed, are the line's `spoken` in the answer, whatever the conversion left
  in the letters it was written in and whatever the check finds in them, and the line is asked of its speech API at
  once; no model is ever asked (「The spoken words」). Converted words past 30,000 characters are answered 422
  `spoken-too-long`.
- **A line taken in is handed to its speech API whole,** and no line within the bounds above is refused for its
  length; the speech answer's clock bounds the call (「The clocks」).
- **The sound** is answered only once the state is `done`; before that, and where a failed synthesis left
  none, 404 `not-found`. A sound is kept under the data root, never in the database.
- **A line a stopped process left is taken up by the next.** As the service starts, every synthesis still
  `waiting` or `speaking` is spoken again from its words, in the language it was taken in with, its spoken
  words converted where none stand, and a briefing spoken by it is ended and told as its synthesis ends. One whose
  voice no list holds any more, whose voice is not served, or that recorded no language it was taken in with, fails. Nothing a caller took in is left `waiting`
  with no process to speak it.
- **A key makes a line once.** `key` is the caller's own name for a line, of at most 200 characters and not blank,
  in whatever shape the caller keys its work by. A `POST` naming a key that a synthesis `waiting`, `speaking`,
  `done` or `stopped` already holds takes nothing in and is answered 200 with that synthesis, whatever else the body says; once
  the one holding it has `failed`, the key takes a new one in. Two calls with one key at once take in one synthesis
  between them. A key that is blank or longer is answered 400 `bad-request`.
- **One synthesis speaks one text.** There is no list route: a caller that wants to know a synthesis it
  started reads its member or listens to the stream.

## The spoken words

Every line the engine speaks, a synthesis's and a briefing's alike, is two texts, and no line reaches a voice
any other way.

- **`text` is the written words:** what people read of the line, the caption, the reading a road folds under a
  voice note, a transcript. The engine keeps them as they were given, and a briefing's as the script its reading
  rules make of them (「Script readings」); nothing else changes them.
- **`language` is the language the line is said in,** `ko` or `en`; any other is answered 400 `bad-request`. A
  voice says a line of either language, and the spoken words are made and checked in the line's.
- **Where `language` is absent, the written words decide it** (a briefing's script, a synthesis's `text`): each
  word between spaces that holds a Hangul letter is a Korean word, and each other word that holds a Latin letter
  an English one. A line with more English words than Korean is said in English, with no Korean reading of its
  words; one with as many Korean words or more is said in Korean, so a Korean line carrying English names, terms
  or code, whose particles are written onto them, stays Korean. A line holding neither, a line of figures or of
  another script, is said in the voice's own language.
- **`spoken` is the words the voice says:** the same words as a reader of the line's language says them aloud.
  Every foreign name, acronym, product name and model name stands in that language's reading, every number,
  date, time and unit in the words a reader says, and a web address, a file path, code and markup are said in a
  few words for what they are or left out. What is said in one breath stands as one word with no space inside it,
  a decimal, a version and an acronym read by its letters among them, since a voice pauses at every space, and
  inside it the joins a voice would otherwise say part by part are written as they sound in that breath, since a
  voice says what is spelled: the letter names of an acronym run together, and a decimal point tensed and its
  final consonant carried onto the figure after it. A number's own words keep their spelling, so every number
  reads as the one written. A number of four digits or more is two runs, broken after its
  hundreds, with its counter written onto the last. An
  identifier that is no word, a commit hash among them, is said by its first four characters alone. A time zone's
  abbreviation is said as the place it names, before its time. Nothing else differs from the written words.
- **The engine makes them in two stages, and the caller may write the third: the script, the mechanical conversion,
  and the caller's own `spoken`.** The written words are the script the line's own reading rules made of what its
  caller sent (「Script readings」, `docs/voice-plan.md`, 「A line is spoken as a script」). The mechanical conversion
  (`docs/voice-plan.md`, 「The mechanical conversion」) then puts in every reading the voice name table agrees for the
  line's words and says every figure and capital-letter abbreviation its own rules settle, by code, with no model asked.
  Its words are the line's spoken words as they stand. Every road a line is spoken on runs the two in this order: a
  synthesis's, on the words it takes in, a briefing's, on the script its reading rules made of them, and a line an
  earlier process left, on the words its row keeps. Where a caller writes `spoken` itself, its words stand to the
  check against what the conversion made.
- **The caller finishes the reading.** A caller that sends words for a voice to say reads what the conversion made and
  left before it sends (`POST /spoken-conversions`, the hosted tool's `voice/convert`), writes what the conversion
  left as the ear says it, and sends that as `spoken`; a reading worth keeping is set in the name table
  (`PUT /voice-names/{written}`, `voice/reading_set`, 「The conversion and the name table」). Context still decides what
  only context decides: how a name no row holds is read, and what a web address, a path or a piece of code is said
  for. The engine's reading rules (「Script readings」) unfold markup into the written words and never read them.
- **The check:** before a line is spoken its spoken words are checked for what was left unconverted or misread.
  It finds, and the engine never mends:
  - a letter of another script than the line's language writes: a Latin letter in a Korean line, a Hangul letter
    in an English one;
  - a digit, in every voice;
  - the marks a web address, a path, code or markup is written with: a slash or a backslash, and any of
    `` ` `` `*` `_` `#` `|` `<` `>` `[` `]` `{` `}` `~` `=` `^` `@` `$` `%` `&` `+`, and a character of the
    private use area;
  - a number of the written words that the spoken words do not say, in any of the readings the line's language has
    for it: a whole number in its own words, figure by figure, as a count, as an hour, or by a name's figures in
    English, and one before a counter that asks a reading of its own, a native count, an hour or a month, in that
    reading alone; a decimal or a version as its parts and its points, a point tensed and carried as above; and one
    followed by a percent sign with the sign's word after it. A number written onto a Latin letter or among the
    marks of code is a name's or the code's and is not looked for, and a run of three parts or more is also said
    where its parts are each said, as a date is. The spaces and the sentence punctuation of the spoken words do not
    count, and the check names the written number with the reading the engine would give it;
  - in a Korean line, a word of the written words written in Hangul that the spoken words leave out, move or spell
    otherwise. Every run of Hangul syllables of the written words is looked for in the spoken words' own syllables,
    in its order, so the spaces and the punctuation do not count and the words the rules add, a time's counters
    among them, are allowed. A run changes only at its joins as the rules change them: a particle or a copula
    written onto a figure, a name or a mark may stand in its other form, contracted or not
    (`data/ko/voice-script.yaml`), a name's final consonant may be carried into a run after it that opens on no
    sound, and a run's own final consonant onto a name after it. A word of code, a path or an address, one holding a
    slash, a mark of code or a call's empty parentheses, and a span the script marks as code are said for what they
    are or left out, and are not looked for. An English line's words are not looked for. The check names the written
    word it did not find.
- **The check is held against the line as the mechanical conversion gave it,** whatever wrote the spoken words: a
  caller's `spoken` and the conversion's own words alike. A word the table or the figure rules settled is therefore
  looked for as the code wrote it, and a `spoken` that says it otherwise does not stand. Nothing the check refuses is
  mended by the engine.
- **A `spoken` a caller passed is refused where it fails the check,** so no caller speaks a line over the owner's row
  or leaves a figure unsaid: 422 `unconverted-run`, the sentence naming the first word that failed and what it holds,
  so a caller that claims to have converted a line and did not is caught; it corrects that word and asks again. Where
  the caller's own written words are what failed, the sentence names its word rather than the reading the engine's
  conversion put in its place. The conversion's own words are the one line the check refuses nothing in: what it finds
  there is kept with the line's record and the line is spoken as it stands.

## How the engine derives the spoken words

- **Only code makes the words the engine derives.** Every line taken in without `spoken` is converted by code
  (`docs/voice-plan.md`, 「The mechanical conversion」), and the converted words are the line's spoken words
  themselves: no model is asked, no session is started and nothing of another unit is held for the line. A word the
  conversion left stands in the line as it was written, and the first thing the check finds in the converted words is
  kept with the line's record while the line is spoken all the same.
- **Every reading the table agrees is in the words.** The conversion puts a row in where it says a whole word, matched
  as the table keys it: a spelling is held where nothing that is a letter or a figure stands before it and no roman
  letter or figure follows it, so a Korean particle may be written onto one and a spelling holding a hyphen, a dot, a
  space or a number is matched as the table keys it; matches are made without regard to case, and where two spellings
  stand at one place the longer is taken, so a name that holds a shorter one inside it is matched whole. A row whose
  reading the check refuses for its own spelling goes into no line, and where more than one reading is right for a
  word none goes in. What the conversion leaves stands in the line as it was written: a name no row holds, an
  address, a path or code, a figure the rules do not settle, and a figure of an English line.
- **The conversion is run once for the line,** where it is taken in. A name table that will not answer leaves the line
  `waiting` on its words and is asked again after the name table's clock's wait (「The clocks」). Where a line stands
  with no conversion kept, one an earlier process left among them, its speaking runs the conversion then, and what it
  gave is kept as the line's record.
- **A template of `data/<language>/voice-script.yaml` that does not fill fails the line, naming the template and the
  file,** where the line is taken in (answered 500 `failed`) and where its speaking runs (the synthesis fails at
  once, with no try asked again); it is never read as a word that is no figure.
- **What each stage gave is kept with the synthesis's row** (`docs/store.md`, `voice_syntheses`): the converted line,
  what the conversion changed and what it left, what the check found in the converted words, and which stage's words
  the voice says, `code` or `caller`. It is the engine's own record and none of it is answered to a caller.
- **The engine writes no row of the name table from a line.** A row is its owner's and its callers': a reading set
  with `PUT /voice-names/{written}` wins from then on (「The conversion and the name table」).
- **Spoken words hold at most 30,000 characters,** the bound a caller's `spoken` is held to; a line whose converted
  words run longer is refused where it is taken in, and a caller's longer `spoken` is answered 400 `bad-request`.
- **A line whose name table never answers fails.** The name table's tries are paced as the clock says (「The clocks」);
  once the last has failed, the synthesis fails, its `failure` saying that its words were not converted after so many
  tries and why the last one failed.

## Briefings

| Route | Body or query | Answer |
|---|---|---|
| `POST /briefings` | `voiceName`, `text`, `spoken?`, `language?`, `chatId`, `messageId?`, `kind`, `title?`, `emotion?`, `plays?`, `key?`, `askedBy?`, `service?`, `alerts?` | 201, the briefing; 200, the one its `key` already names |
| `GET /briefings` | `chatId?`, `messageId?`, `kind?`, `awaitsLine?`, `after`, `limit` | a page of briefings, newest first |
| `GET /briefings/{briefingId}` | | one briefing |
| `POST /briefings/{briefingId}/line` | `messageId`, a number or null | the briefing |
| `GET /briefings/{briefingId}/sound` | | the sound, OGG/Opus, with `Range` once the briefing is done; while it is being made, as its synthesis's, `audio/wav` where a registered service says it or alerts are joined into it |
| `POST /briefings/stop` | `chatId?`, `kind?` | the briefings it stopped, a page whose `more` is false |

- **A briefing is a line spoken for a room in a voice,** kept with the room and the line it speaks: `id`,
  `chatId`, `messageId` (the line, null while it awaits one), `kind`, `title` (null where none was given),
  `voiceName`, `text` (what was spoken), `emotion`, `synthesisId`, `state`, `durationMs` (null until done),
  `plays`, `awaitsLine`, `voiceMessageId`, `startedAt` and `finishedAt` (null until it ends).
- **Three kinds, each saying how its line stands to the room:**
  - a `summary` is what a listener hears live: a line or two of a line's gist, written to be heard, with a
    one-line title a listener shows in place of the words; it may be spoken before its line stands;
  - a `full` reading is a whole line read out, kept on that line, which a listener plays only when asked; it names
    its line, and one that names none is answered 400 `bad-request`; its line never moves;
  - a `speech` is a line an agent says to a room in its own voice: its caller sends the sound into the room as a
    voice message and names the line it went out as once it stands, so it may be spoken before its line stands.
- **A briefing is a voice speaking as itself to a room.** Every other sound the engine makes, a synthesis taken in
  through `POST /syntheses` or the hosted tool's `voice/generate`, is no briefing and is told on no briefing
  event, so a listener that follows a speaker as it speaks hears the briefings alone.
- **It is spoken as a synthesis is.** `POST /briefings` answers at once, state `waiting`; the engine reads the
  words into a script by its own reading rules (「Script readings」), and the script is the written words of a
  synthesis in the named voice, `spoken` its spoken words where the caller gave them and converted where it did
  not (「The spoken words」), spoken on its voice's road as any synthesis is (「Syntheses」). `text` is the script, and the
  `askedBy` the caller names is its synthesis's (「Conventions」). Its `state`,
  `durationMs` and `failure` are its synthesis's, and `synthesisId` names it, whose `wait` and `waitingOn` say what
  it waits on; the `failure` a briefing carries is its own sentence for why it was never voiced, naming where it
  ended — its spoken words never standing, or its speech API — so its caller, which owns what the room hears
  of those words, is told without reading past it. `text` must hold something to say, within a synthesis's bounds (「Syntheses」); a `spoken` that is empty or
  fails the check is 422 `unconverted-run`, a voice no list holds is 404 `not-found`, a voice that is not served is
  422 `retired-voice`, and an emotion outside the policy's is 422 `unknown-emotion`.
- **A briefing that names `service`** is said by that registered service in its voice (「Using a service」), for the
  person `Owner-Key` names; one the person may not use is refused before anything is taken. Its words are made and
  kept as any briefing's, `voiceName` naming the voice they are written for. Its sound is a 24 kHz mono 16-bit WAV
  that grows as the service gives it, its header's two sizes the largest there are, and once the service ends it is
  kept as OGG/Opus where every synthesis's sound is. A restart does not say such a line again: it ends `failed`.
- **A briefing may hold alerts,** short sounds joined into its own sound. `alerts` lists at most 8, more being 400
  `bad-request`, each `{sound, at}`: `sound` is a name in the `[alerts]` table of the voice's folder
  (`docs/voice-plan.md`, 「The voices」), and `at` how many characters (Unicode scalar values) stand before the words
  it is heard before, counted in `spoken` where the caller gave it and in `text` as it was sent otherwise. The sounds
  are part of the sound kept and served. While it is made that sound is a 24 kHz mono 16-bit WAV that grows, as a
  registered service's is, and then OGG/Opus.
  - An alert whose sound the folder does not give, or whose place the spoken words do not settle, is left out and told
    in the journal: one after a web address in `text`, which the script takes out, one inside a word, a number or an
    abbreviation said, `spoken` the caller gave included, or one no word follows. An apostrophe, `-`, `_`, `/`, `&` or
    `@` between two letters or figures makes one word of them (`24/7`, `R&D`); where signs stand in a row, as in
    `C++/Rust` or `https://`, none of them does. One asked between a word and the signs closing it is heard after
    those signs.
  - A full stop no space follows stands inside a name or an abbreviation before a small letter, whatever letter or
    figure is before it (`main.rs`, `h264.mp4`, `s3.example.com`, a Korean word before `pdf`), between two capitals
    where a third follows (`README.MD`), after a single Latin letter another Latin letter follows (`U.S.`), after a
    Latin letter before a single one with a stop of its own (`Ph.D.`), after the last letter of such a run where a
    letter or a figure is written onto it, and after a Latin letter before a figure (`No.5`). A `.`, `,`, `:` or `~`
    between two figures stands inside a number or a span (`3.5`, `10:30`, `3~5`).
  - A sentence's end written the same way with no space after it, as in `Done.3`, `done.next`, `Plan B.Next`,
    `Total 3.next` or `API.CPU`, or a Korean sentence before a small Latin letter, is read as one too, so an alert asked
    there is left out; with a space after the stop it is heard. A name written as any other sentence's end is taken for
    one, so an alert is heard inside it: `Mr.Kim` and `Report.PDF`, written as `Done.Next` is, `file2.PDF`, and a Korean
    word before `.PDF` or `.7z`. One is heard too inside a span whose first figure has a word after it (`3pm~5pm`).
  - A stretch of signs alone, such as an ellipsis or an opening bracket, is never asked of the speech API by itself:
    it is said with the words after it, and its alerts and theirs are heard in order before the signs. A line of signs
    alone is said without its alerts.
  - A line no alert is left in is made and kept exactly as one that asked none.
  - A part is had once 50 ms of its speech, 2,400 bytes, came, and nothing of it is heard before: an alert after the
    first part is written only then. One is not had whatever the cause: its speech API refusing it, answering it in
    another form than bare samples (「A speech API」), ending its answer or breaking off before then, or passing the
    speech answer's clock (「The clocks」). No word can be heard in 50 ms, so asking its words again repeats none.
  - Where a part after the first is not had, the line goes on in the same sound: its words from that part to its end
    are asked once more as one part and joined with no further alert, which the journal tells. The reader is not cut
    and hears no word twice.
  - A line is made again whole without its alerts, which the journal tells, where its first part or that rest of it is
    not had, where its sound would pass thirty minutes, or where its encoder fails. In the first two its reader, where
    something of it was already being heard, is cut and reads the sound again (「Hearing a line while it is made」). An
    encoder is run only once the line's sound is whole, so a reader hears that sound to its end, alerts and all, and
    is not cut: it has nothing to read again, and only the sound kept is without alerts. A speech API that breaks off
    a part past its first 50 ms fails the line, as it does any line whose sound is being heard, since which words were
    heard is not known; a first part whose opening alert still waits for its loudness has not been heard, and the line
    is made again whole.
  - In a voice with a `[reading]` table (`docs/voice-plan.md`, 「A reading voice」), the voice may sound different from
    one part of the line to the next.
  - Each part is waited for as long as a whole line is, on the speech answer's clock, and so is each piece of the
    speech an alert opening the line waits for. A speech server answers nothing until it holds a card and its first
    sound stands, so a part queued for a card and a server that will never answer look the same from outside: a
    shorter clock would give up a part whose turn is coming and queue its words anew. The line may therefore stand
    silent before a part while a card is awaited, and a server that never answers is waited for once for the part, once
    for the rest of the line and once for the whole of it.
  - A line a registered service says, and one a restart takes up again, are said without alerts.
- **A key makes a briefing once,** as it does a synthesis (「Syntheses」): the key is its synthesis's, and a `POST`
  naming a key the synthesis of a briefing holds, not yet `failed`, is answered 200 with that briefing. A key a
  synthesis holds that speaks no briefing is answered 409 `conflict`.
- **Whether it plays by itself is the caller's to say** in `plays`, true where absent, and the engine keeps what
  it was told. A listener plays by itself only a `summary` or a `speech` whose `plays` holds, once
  `briefing.ended` says it is `done`, and which of the two it plays is its own: a speech is in its room already
  as a voice message, so a listener that plays a room's sound leaves it, and one that shows the speaker speaking
  plays it. A listener plays a `full` reading only when somebody asks for it, and shows a briefing it learns of
  more than two minutes after it ended rather than playing it.
- **Stopping silences at once.** `POST /briefings/stop` stops every briefing of the room `chatId` names, or of
  every room where the body names none, of the kind `kind` names, or of every kind where it names none, that has
  not ended: one `waiting` and one `speaking` alike, and one whose synthesis is done but whose end is not yet told.
  A `kind` other than `summary`, `full` and `speech` is answered 400 `bad-request`. Each is `stopped` from that moment, its `finishedAt` the
  moment it was stopped; its speaking is ended where it runs, and no sound of it is served. Each is told as `briefing.ended`, its synthesis as `synthesis.ended`, and then one `briefings.stopped`
  names the room, the kind and the briefings it stopped, told even where it stopped none. A stopped briefing never plays and
  is never spoken again, whatever its caller does next: its key stays held, so a `POST` naming the key answers it,
  `stopped`, and a restart takes up no stopped line. A briefing that ended before the stop keeps its end.
- **A listener hearing `briefings.stopped` falls silent for its room and its kind,** for every room where `chatId`
  is null and for every kind where `kind` is null: it stops the briefing of that room and kind it plays, and plays
  by itself none of that room's briefings of that kind that ended before the event. A stop of summaries leaves a
  full reading somebody asked for playing.
- **A summary or a speech may be spoken before its line stands.** One taken in with no `messageId` awaits its
  line, and `POST /briefings/{briefingId}/line` names it, or lets it go with null; either way it no longer awaits
  one, and `briefing.changed` says so. A full reading's line is never moved; asking is 409 `conflict`.
- **The page** is read newest first; the cursor is the last briefing's `id`, as a number, and the page starts
  below it. `chatId`, `messageId`, `kind` and `awaitsLine` narrow it.
- **A briefing the engine did not speak,** a row kept from before it spoke briefings, names no synthesis and no
  voice, reads `done`, and serves no sound; `voiceMessageId` names the voice message the room heard it as.
- **The sound** is answered only once the state is `done` and the engine spoke it; before that, 404
  `not-found`. It is the synthesis's own sound, kept under the data root.

## The speech API

The engine serves OpenAI's speech API, so a caller of that shape needs its address, a bearer, a model and a voice.
It stands behind the same door as every route (「Who calls」, the segment being `v1`), its field names are that
API's own, and its failures are this engine's (`code` and `error`).

| Route | Body | Answer |
|---|---|---|
| `POST /v1/audio/speech` | `model`, `voice`, `input`, `response_format?`, `passage?` | 200, the line's sound as one stream, `audio/ogg` (OGG/Opus), or `audio/pcm` (24 kHz mono 16-bit little-endian) where `pcm` is asked, from its first sound on; the stages up to that sound in the `Speech-Timing` header |
| `GET /v1/models` | | `{"object": "list", "data": [...]}`, each model its `id`, `object` and `owned_by` |

- **A `passage`,** 1 to 64 characters, names the answer a line is a sentence of: a voice that reads carries the lines
  of one passage on from each other, in the order they come. A speech stream hands it to its voice's speech API.
- **Every model is forwarded** to the speech server `[speech_server]` names, with the same `model`, `voice`,
  `input` and `passage`, and its sound is answered as it comes, piece by piece. Where no speech server is named, a model is answered 400
  `unknown-model`. The speech server's 400 is answered 400 `bad-request` and its 404 is answered 404 `not-found`;
  any other failure of it is 500 `failed`, the sentence naming the node and the address.
- **A forwarded line holds a card of `voice`** (「The voice servers and the card」): the engine asks the master a
  demand with the work key `voice:speech:<random>` and a reference naming the voice, asked with a `waitMs` of one
  second so a card free now is granted in the answer, waits for its grant, and speaks the line on the speech server
  of the granted node. Where another line of the same process holds a card, the line uses that card too and the
  master is asked nothing; a line whose demand was already asked, and is not granted at once as another line comes to
  hold a card, gives its demand back and uses that one. The card is given back as the last line using it ends. The demand is given back once the sound has been handed on to its end, and as the caller goes, while the
  card is waited for too. A refusal of the master's is 500 `failed`.
- **The sound is handed on as it is made.** The answer starts with the first sound; its `Speech-Timing` header is
  the speech server's own JSON of the stages up to that sound, with `cardWaitMs` (the wait for the card), `nodeMs`
  (the node call up to the first sound) and `node` added. A failure before the first sound is the failure's own
  status; a sound that breaks off after it ends the connection without ending the body, so no part of a line reads
  as a whole one.
- **The speech server stands on every voice node** and listens on the node's loopback, `address` being the address
  as the node sees it, so every call goes through the node's own shell: `curl` there sends the body under the node's
  own copy of the token, `~/.config/bmo-voice/speech.token`, and the answer is read as the server writes it, by
  commands that each follow it for ten seconds and are followed by one that takes up where the last stopped. Each
  command answers within the node's answer clock, the call as a whole within the speech answer's clock, and a call let go of
  is ended on the node. A node out of reach is 500 `failed`, naming it.
- **`input`** holds something to say in at most 10,000 characters, else 400 `bad-request`.
- **`response_format`** is `opus`, which an absent one means, or `pcm`; any other is 400 `unsupported-format`. A field the
  table does not name is 400 `bad-request`.
- **The models** are those the speech server names on its own `GET /v1/models`, asked with no card on the first
  node of the voice node list whose shell answers. Where no speech server is named, the list is empty; where one is
  named and no node answers, or that node's server does not, the list fails with 500 `failed`.

## Spoken talk

A talk said aloud stands on three routes: one hears what a person said, one hears a live talk as it is said, one says
a written line as it is made.

| Route | Body | Answer |
|---|---|---|
| `POST /hearings?language=<code>&talk=<name>&service=<id>` | a WAV of at most 10 MiB | 200, `{text, seconds, timings, speaker?}`: what was heard, the sound's length, the stages of the hearing, and who spoke where a talk is named |
| `GET /hearing-streams?language=<code>&talk=<name>&silenceMs=<n>&patienceMs=<n>&service=<id>&expected=<key,…>&names=<name,…>` | a WebSocket upgrade | 101, the socket a live talk is heard over |
| `POST /speech-streams` | `voiceName?`, `text`, `language?`, `passage?`, `service?` | 200, `audio/pcm` (24 kHz mono 16-bit little-endian) from the line's first sound on, the stages up to it in the `Speech-Timing` header |

- **A hearing that names `service`** is heard by that registered service (「Using a service」) with no card and no
  node, its corrections and speaker as any other's. `seconds` is measured from the WAV, a sound that is none being
  400 `bad-request`, and `timings` carries `hearMs`, `service` and `provider`, the form's key.
- **A hearing that names no service** is heard by the speech server on the node of a card the master grants it, as a forwarded line holds
  one (「The speech API」), and the card is given back as the hearing ends or its caller goes. `language` is a two or
  three letter code, detected where absent. `text` comes back put right by the hearing corrections (「Hearing corrections」), and is empty where the sound holds nothing to hear. `timings` carries
  the server's `hearMs` and `device` with `cardWaitMs`, `nodeMs` and `node`. A sound the node's command cannot
  carry goes up to a hub node as a file. A refusal of the server's is 400 `bad-request`.
- **A hearing names its speaker only where `talk` is given,** a name its caller chooses for the talk, 1 to 64
  characters, which the engine reads into nothing; a hearing without one runs no speaker model and answers no
  `speaker`. The speaker is judged in the engine's own process while the node hears, so the hearing takes no longer than
  the slower of the two. `speaker` is `{key, unknown, score, voices, utterance}`: `key`, the key of the registered person
  (「Voice prints」) whose print the voice is above the policy's `threshold` and `margin` against, or whose voice the
  talk already holds it to be (「The policy」); else `unknown`, the
  number from 1 of an unknown voice within the talk, which the talk holds in memory only and forgets once it goes
  unused for the policy's `talk_forget_minutes`; `score`, the best score against the registered people, null where
  nobody is registered; `voices`, how many different voices the talk has heard so far; and `utterance`, the number the
  utterance is learned by, never given twice, across restarts too. A sound that is not a 16 kHz
  mono 16-bit WAV, or runs less than the policy's `min_seconds`, is not judged: `key`, `unknown`, `score` and
  `utterance` are null and
  it counts for no voice. Where the speaker cannot be told apart at all, the print key is missing or the model is not
  installed, the hearing is answered without `speaker` and `timings.speakerFailed` says why; otherwise `timings.speakerMs`
  is what judging took. `number` is null and `settled` true here, and `sure` true where the sound cleared the
  registration threshold or scores `sure_threshold` against its person. Telling a voice apart grants nothing, and the engine answers a key and never a name.
- **A hearing stream** takes `language` and `talk` as a hearing does, both required, `silenceMs`, the silence of a
  part's voice at which its pause is judged, and `patienceMs`, the pause that ends a part whatever it sounds like, at
  least `silenceMs` and at most 60000, and optionally `expected`, the keys of the voices the caller expects, separated
  by commas. A call that could not be heard is refused before the upgrade, as a hearing is,
  and so is one while the diarizer, the speaker model or the sound model is not installed (`install.toml`,
  `live-models` and `speaker-model`), `failed`.
- **Names to listen for** are `names`, optional and separated by commas, the most wanted first. Each is put as the
  talk's language says it (`docs/voice-plan.md`, 「How names are said」), repeats are dropped and the first four listened for, in the words so
  far as in a part's. The speech server answers each sound of up to 3 s with and without them, the answer with them
  made from the sound's start, and takes a name only where the sound bears it; a longer sound is heard without them. A server that refuses `names` hears the sound again without them. A talk heard by a `service` sends it no
  name.
- **In,** binary messages are the talk's sound, 16 kHz mono 16-bit little-endian, all of it, silence included; one
  holds at most 1 MiB. A text message is passed over.
- **Who speaks** is heard by the diarizer every `step_ms` (「The policy」), each voice keeping its number for the talk.
  A voice that speaks 0.3 s opens a part, from 300 ms before its first word, and the part is its own; while no part is
  open the latest second of sound is kept. `{"type":"speaking","on"}` is true as a part opens, and false, after the
  last part, once every opened part was told or dropped and nobody speaks.
- **A part** is a stretch one voice spoke, told as `{"type":"part","id","text","from","to","more","afterMs",
  "quietMs","timings","speaker"}`, in the order said.
- **Speech goes on** from the part's voice's last word while no break in it runs over 150 ms, whoever it is heard as,
  speech no number is given to included; a later hearing does not take that last word back. Where another number in it
  spoke along with 80% of the part's voice's frames, or none of those is left, it is the same speaker and the part is
  now that number's. Another voice that speaks 1.2 s of it ends the part where it began, and its own part begins.
- **A pause** is `silenceMs` without that unbroken speech. At a pause the words are heard and the turn model judges,
  again every `judge_again_ms` of the pause, whether the speaker is done (「The policy」); the part ends once it is
  judged ended or the pause lasts `patienceMs`, and speech going on before that goes on with it. It is cut in the middle
  of the pause, and no later than another voice's first word in it. Where another voice has spoken 0.4 s since the
  part's voice stopped, the part is cut where that voice began and its part begins: at once where it speaks after a
  break, else as the part's pause ends.
- **A part's place** is told by `from` and `to`, sample numbers of the sound sent; a part's `to` is the next one's
  `from`, but for sound no part holds. A part said five minutes long is cut where it stands. `more` is true where the
  pause reached `patienceMs` judged not ended, the part was cut at its length, or its voice speaks on already. `afterMs`
  is the silence between the part told before and this one, absent from the first, and `quietMs` the time since its
  voice stopped. `id` is never given twice. `text` is put right as a hearing's is; a part with no words is not told.
  `timings` is a hearing's, with `speakerMs` or `speakerFailed` and `settledMs`, from the cut to the telling.
- **A part's `speaker`** is who its voice is, judged from the frames that voice itself speaks in, where they run
  `part_min_seconds`; only a part that is told is written down. It has a hearing's fields and `number`, the voice's
  number in the talk, which stays once it is named. A voice is a registered person where this part clears the
  registration rule, where it was named one before, or where all it has said runs `settle_seconds` and scores
  `expected_threshold` against a key in `expected`, `expected_margin` ahead of everyone else registered. Otherwise
  `unknown` numbers it from the first told part. `settled` says no more is to be told of it: it is named, or has
  spoken `settle_seconds`. `sure` says the part may be added to the person's print: it clears the registration rule,
  or scores `sure_threshold` against them.
- **The words so far** are told as `{"type":"partial","text","speaker"}`, `speaker` who the voice now speaking seems
  to be, which writes nothing down and has no `utterance`: the part is heard again once `partial_new_ms` of new
  sound stands and no hearing of it is out, after its first two hearings going on from the words last heard. A talk
  whose service cannot go on from words is told no partial, and hears each part whole once it ends.
- **What sounds** is heard by the sound tagger every `sound_every_ms`, from the frames of the latest
  `sound_window_ms` nobody speaks in, where they run `sound_least_ms`. A class of `policy/sounds.toml` is heard from
  the probability `sound_starts`, and has ended once under `sound_ends` for `sound_ends_after_ms`. Once a class ends or
  has been heard `sound_told_after_ms`, `{"type":"sound","id","from","to","sounds":[{"name","code","score"}]}` is told,
  the `sounds_most` likeliest of the classes not yet told; a class is told again only after it has been gone
  `sound_again_after_seconds`. `name` is the class's AudioSet name and `code` what a screen words it by; speech,
  silence, sound effects and the feel of a place have no code and are never told. `from` and `to` are sample numbers
  of the sound sent, and `from` may stand before the `to` of a part already told. A tagger that does not run is logged
  and the talk goes on without sounds.
- **While nobody speaks,** `{"type":"quiet","to"}` is told every five seconds of sound: no part holds any sound before
  the sample `to`, and no sound still to be told begins before it.
- **What could not be done** is told as `{"type":"failed","code","reason"}`: a part that could not be heard, which is
  dropped; `turn-unjudged`, told once, where the turn model is not installed or does not run, parts then ending at
  `patienceMs`; or who speaks not being heard, `failed`, after which the socket closes.
- **The turn model** is run by the service itself, on the last eight seconds of the part; where it is not installed
  (`install.toml`, `turn-model`) no pause is judged.
- **The card** is held from the talk's first sound until `card_hold_seconds` after its last voice, so no hearing of
  the talk waits for one; a talk that names a service asks none.
- **A speech stream that names `service`** is said by that registered service in its voice (「Using a service」).
  The words are made as below, in `language`, else the one they are written in, else that of the voice
  `voiceName` names where one is given; where none of these says it, the script is handed on unconverted. An
  unknown `voiceName` is 404 `not-found`.
- **A speech stream that names no service** needs `voiceName`, else it is 400 `bad-request`. It says `text` in the
  voice of the table `voiceName` names, by the speech API its `voice.toml`
  names, asked for `pcm`. The written words are made a script for the ear and converted as a synthesis's words are
  (「How the engine derives the spoken words」), in `language`, else the one they are written in, else the voice's.
  Nothing of it is kept. An unknown voice is 404 `not-found`; a text with nothing to say is 400 `bad-request`. A
  caller that goes away closes the call of the speech API.

## Voice prints

A person who consented has a print learned from what they said in a talk, so a talk can tell who spoke. Recognising a
voice grants nothing: the engine keeps keys and prints and no permission, and a key is its caller's to read.

| Route | Body | Answer |
|---|---|---|
| `POST /voiceprints/{key}/learnings` | `{talk, utterances, consent?}`: the talk, the `utterance` numbers its hearings answered, the consent's version | 200, `{key, model, seconds, consentedAt}` |
| `GET /voiceprints/{key}` | none | 200, the same four members |
| `DELETE /voiceprints/{key}` | none | 204 |

- **A print is made only with a consent.** `consent` names the version of the consent the person gave, 1 to 64
  characters; a learning for a key with no print of the policy's model that names none is 400 `bad-request`. A print
  that is added to keeps the consent it was made with.
- **A learning takes in the utterances named,** each the speaker model's embedding the talk keeps of it (「The
  policy」); one already learned adds nothing. An utterance the talk no longer keeps is 404 `not-found`, one of a
  voice that is another key's is 409 `conflict`, and either way nothing is learned. A `talk` of other than 1 to 64
  characters, no utterance or a key of anything but 1 to 64 letters, digits and `-_.:` is 400 `bad-request`. From then
  on the talk answers those voices with the key.
- **The print is the sum of those embeddings,** sealed with AES-256-GCM under the SHA-256 of the token in the file the
  settings' `print_key_file` names (`docs/store.md`, `voice_prints`). No sound is kept. Where no key is named or the
  file holds none, a learning is 500 `failed` and keeps nothing.
- **No answer holds a print.** `GET` says that a person is registered and when they consented; a key with no row, or
  with one made by another model than the policy's, is 404 `not-found`.
- **`DELETE` deletes the row and the print held in memory at once,** whatever model made it, with what every talk keeps
  of that person's voice; a key with no row is 404 `not-found`. A deleted person is told apart by no talk from then on.

## Transcriptions

| Route | Body | Answer |
|---|---|---|
| `POST /transcriptions` | `language`, `files`, `wait?` | 201, the transcription |
| `GET /transcriptions/{transcriptionId}` | | one transcription |

- **A transcription:** `id`, `language`, `state`, `text` (null until done) and `createdAt`. Its state is
  `waiting`, `running`, `done` or `failed`.
- **`files` are paths on the engine's own machine,** one or more, in the order their words are answered. A
  language other than `ko` or `en` is answered 400 `bad-request`.
- **The answer is immediate,** state `waiting`, without `wait`; the transcription runs apart and ends `done`, with `text`
  holding one file's words to a line in the order given, or `failed`. The end is published as
  `transcription.ended`.
- **With `wait` true the answer comes at the end,** the ended transcription. Closing the call ends it at once,
  waiting or running, as `failed`; the call holds it, so it has no caller's clock.
- **One runs at a time,** in the order taken in: a transcription is `waiting` until its turn comes and `running`
  from then.
- **A caller reads its transcription** by `GET /transcriptions/{transcriptionId}`; taking it in and each read of one
  that has not ended start the caller's clock again. One not read for `caller_gone_seconds`, 120, fails, waiting or
  running.
- **A running one is bounded:** one not heard within `transcription_seconds`, 1800, of its turn fails.
- **A failed one's reason** stands in the service's journal. Ending a running one kills the transcriber's processes.
- **A service asked to stop fails every one not ended,** and a service starting fails those an earlier process left
  `waiting` or `running`: no row keeps its files.

## Encodings

`POST /encodings` with `fromWav`, the path of a reference recording on the engine's machine, writes it out
as an OGG/Opus sound and answers 201 with an encoding: `id`, `state` (`done`) and `createdAt`. A path that
is no readable file is answered 422 `unreadable-source`; a failed encode is 500 `failed`. The sound is kept
under the data root; no route serves it.

## Script readings

`POST /script-readings` with `text` and `language?` answers 200 with `script`, the text made speakable by the
engine's own reading rules, and `sentences`, the script cut after each of its end marks, their marks kept.
It asks no model, takes no card turn and keeps nothing. A language other than `ko` or `en` is answered 400
`bad-request`.

## The conversion and the name table

| Route | Body or query | Answer |
|---|---|---|
| `POST /spoken-conversions` | `text`, `spoken?`, `language?` | 200, the conversion |
| `GET /voice-names` | `after`, `limit` | a page of rows, in the order of their `written` |
| `PUT /voice-names/{written}` | `ko`, `en` | 200, the row |
| `DELETE /voice-names/{written}` | | 204 |

- **A conversion** is what a line is made into before it is spoken, as a briefing's script is made: `language`, the
  line's `converted` words, `changed` (each `written`, `said` and the `rule` that said it: `name`, `particle`,
  `figure` or `letters`), `left` (each `written` and the `reason` it was left: `no_rule`, `partial`, `no_reading`,
  `refused`, `several` or `mark`), `found` (the first thing the check finds in the converted words, null where it finds
  nothing) and `spoken`, the words the voice would be handed: the caller's own `spoken` held to the check as a
  synthesis's is, else the converted words. It speaks nothing, takes no card and keeps nothing. A language other than
  `ko` or `en` is answered 400 `bad-request`; a `spoken` that fails the check, 422 `unconverted-run`.
- **A row of the name table** is `written`, a spelling, and `ko` and `en`, what a Korean and an English line say in its
  place, an empty one leaving the spelling as written in that language. The table is read as the conversion reads it
  (`docs/voice-plan.md`, 「How names are said」).
- **`PUT` writes the row of a spelling,** made where it has none and replaced where it has, the spelling matched
  whatever its case. A Korean reading holding a roman letter, an English one holding Hangul, and a row with neither
  reading are answered 422 `refused-reading`, the sentence saying which; a spelling holding nothing, 400 `bad-request`.
  The row applies from the next line on.
- **`DELETE` takes the row off,** 404 `not-found` where none stands. A seed taken off is not given again
  (`docs/store.md`, `voice_name_seeds`).

## Hearing corrections

| Route | Body or query | Answer |
|---|---|---|
| `GET /hearing-corrections` | `after`, `limit` | a page of rows, in the order of their `heard` |
| `PUT /hearing-corrections/{heard}` | `meant` | 200, the row |
| `DELETE /hearing-corrections/{heard}` | | 204 |

- **A row** is `heard`, a word or phrase as the transcriber writes it, `meant`, the words that were said,
  `hitCount`, `createdAt` and `lastHitAt` (`docs/store.md`, `voice_hearing_corrections`).
- **`PUT` writes the row of the misheard words,** made where it has none and its `meant` replaced where it has,
  `heard` matched whatever its case. Both sides are taken with their words parted by single spaces; one that is
  empty or longer than 64 characters, or a `meant` equal to `heard`, is answered 400 `bad-request`.
- **`DELETE` takes the row off,** 404 `not-found` where none stands.
- **Its callers** are the console, the hosted tool under agency's key, and the receiver, which writes the row of a
  word a person corrects in a talk.

## Speech services

The hearing and speech services registered for a talk, a person's own or the platform's (`docs/store.md`,
`voice_speech_services`). The person is the one `Owner-Key` names; a call that names none is the platform's.

| Route | Body or query | Answer |
|---|---|---|
| `GET /speech-providers` | | the forms a service is registered by |
| `GET /speech-services` | `kind` | the person's own and the platform's they may use; with no person, every platform one |
| `POST /speech-services` | `kind`, `provider`, `label`, `address`, `model`, `voice`, `everyone`, `people` | 201, the service |
| `PATCH /speech-services/{serviceId}` | any of the fields but `kind` | 200, the service |
| `DELETE /speech-services/{serviceId}` | | 204 |
| `POST /speech-services/tests` | `id?`, `kind`, `provider`, `address`, `model`, `voice`, `key`, `sound`, `text`, `language` | 200, `{ms, text?, sound?}` |
| `GET /accounts/{account}/removal` | | `counts.speechServices`, the account's own |
| `DELETE /accounts/{account}` | | `removed.speechServices`, the account's own deleted |

- **Both lists are whole,** in one page whose `more` is false.
- **A form** is `key`, `name`, `offers` (each a `kind`, `hearing` or `speech`, with the model it recommends),
  `address` where the provider has its own, and `keyNeeded`. Each form is its provider's own.
- **A person changes and deletes their own alone,** and a call with no person the platform's alone; any other
  service is 404 `service-gone`.
- **A platform service is used by everyone, or by its `people`,** each `user:<id>` or `unit:<id>`, a unit
  reaching the people under it. They are kept by the account service as `member`s of `voice/speech-service:<id>`;
  where it does not answer, the call is 502 `access-unchecked`. A person is answered such a service without its
  `address`, `voice`, `everyone` and `people`.
- **No key is kept or answered by the voice.** `keyName` is the name a service's key is kept under among the
  secrets of whoever registered it, and `keyHeld` whether one stands there.
- **A person's own address is `https` and the internet's:** one written as a private, loopback or link-local
  number is refused as it is saved, and a name that resolves to such an address is not called. The platform's may
  be `http` and inside. No call follows a redirect.

### Using a service

A hearing, a hearing stream or a speech stream that names a service (「Spoken talk」), or a briefing that names one
(「Briefings」), calls it for the person `Owner-Key` names.

- **A person's own is theirs alone.** A platform one is used by everyone where it is `everyone`, else by its
  `member`s; where the account service does not answer, the call is 502 `access-unchecked`.
- **A service that is not there** is 404 `service-gone`, one the caller may not use 409 `service-not-allowed`, and
  one of the other kind 400 `bad-request`.
- **A call that gives nothing** is 502, its sentence the service's `label` and what was said, at most 300
  characters of it with neither the key nor the address: `service-key-refused` (401, 403, or no key kept where the
  form needs one), `service-over-limit` (429), `service-refused` (any other refusal), `service-slow`,
  `service-unreachable` and `service-bad-answer` (an answer with no words or sound). No other service is asked in
  its place.
- **The words heard or the first sound,** and each piece of sound after it, come within the policy's
  `service_answer_seconds`.

### Trying a service

`POST /speech-services/tests` calls a service once, and keeps nothing.

- **The fields are a registration's,** with `key` the key to try. With `id`, a registration of the caller's own to
  change (else 404 `service-gone`), the fields given stand over its, and where `key` is absent its kept key is
  used; its kind stays.
- **A hearing** takes `sound`, a WAV in base64, and answers `text`, the words heard.
- **A speech** takes `text`, said as it is written in `language`, else the language it shows, and answers
  `sound`, a 24 kHz mono 16-bit WAV in base64.
- **`ms`** is the time to the words heard, or to the first sound.

## Voice servers

`GET /voice-servers` answers a page of the speech servers on the voice nodes, in the node list's order, each asked
its `GET /v1/voices` through its node's shell with no card.

- **A voice server:** `nodeName` (its key), `state` and `voiceNames`. `state` is `running` where the node's speech
  server answers, `absent` where the node cannot be reached, its server does not answer or the settings name none.
- **`voiceNames`** are the voices installed on the server, in name order; empty where it holds none or does not
  answer.
- **The cursor is the last server's `nodeName`.**

## Codes

| Code | Status | Meaning |
|---|---|---|
| `bad-request` | 400 | the body or the query is not the shape the route takes; the sentence names what is wrong |
| `unauthorized` | 401 | the bearer is missing |
| `forbidden` | 403 | the bearer is neither the service's token nor a key holding what the route asks |
| `access-unchecked` | 502 | the account service did not answer the key's check |
| `no-route` | 404 | no route answers the method and path |
| `not-found` | 404 | nothing stands at the key the path names |
| `conflict` | 409 | the change asked for does not fit the member as it stands |
| `service-gone` | 404 | no speech service stands at the id, or none of the caller's to change |
| `service-not-allowed` | 409 | the caller may not use the speech service |
| `service-key-refused` | 502 | the speech service refused the key, or none is kept for it |
| `service-over-limit` | 502 | the speech service is past a limit of its own |
| `service-refused` | 502 | the speech service refused the call |
| `service-slow` | 502 | the speech service did not answer in time |
| `service-unreachable` | 502 | the speech service was not reached, or its answer broke off |
| `service-bad-answer` | 502 | the speech service answered with no words and no sound |
| `gone` | 410 | the events since the number asked for are no longer kept |
| `unknown-emotion` | 422 | the emotion is not one of the engine's policy values |
| `retired-voice` | 422 | the voice belongs to an engine the voice no longer speaks; it is kept and never spoken |
| `unreadable-source` | 422 | an encoding's wav is not a file the engine can read |
| `unconverted-run` | 422 | the spoken words given hold nothing, or hold what the check finds; the sentence names the first word that failed |
| `refused-reading` | 422 | a reading set for a name holds a letter or a script its language does not, or none at all |
| `spoken-too-long` | 422 | the converted words run past 30,000 characters |
| `unknown-model` | 400 | the speech API was asked for a model and no speech server is named to speak it |
| `unsupported-format` | 400 | the speech API was asked for a `response_format` other than `opus` or `pcm` |
| `failed` | 500 | the engine failed; the sentence is the failure |

## The voice servers and the card

- **The card declaration** is `weights/voice.card.toml`: the service `voice`, standing on every node its placement
  names (`spread` `many`), not alone and at a priority below every service that stands alone on the GPU nodes, so it
  joins the reservation of the node it is placed on (`docs/voice-plan.md`, 「Where they run」), yielding the card by
  its process — the adapter's `stop` bans the card and `start` allows it back, the server itself taking the node's
  turn and falling to the processor where none comes — its adapter the node scripts' own. The master reads it from
  this repository's deploy tree (`docs/deploy.md`); no node is named in it.
- **Which node speaks a line is the arbiter's master's to say.** Every line the speech API forwards asks the master
  a demand for one card of the service `voice`, naming no node, with the work key `voice:speech:<random>` and a
  reference naming the voice. The line is spoken on the node of the card granted, reached as
  the node service's answer for that node says, and the demand is given back once the line ends, spoken or
  failed (「The speech API」). A synthesis asks no card of its own.
- **One read of the master serves every waiting line.** No waiting line holds a request of its own open: while any
  line waits, the engine reads every demand the master holds once a second, and each waiting line takes its
  demand's state from that read. However many lines wait, the master is read through one request at a time.
- **A line holds one demand at a time, and forgets it only on the master's word.** A read of every demand may
  have been taken before a line's demand was asked, so a demand the read does not hold is read again by its id,
  and only the master's `404` for that id is the demand no longer held; absence from a read is never enough. An
  ask whose answer did not arrive may have been taken in, so before it is asked again the master's demands are
  read for one of the line's work key: the first found is the line's demand, and any beyond it are given back.
- **Every line runs on the service's one runtime and through its one HTTP client,** whose idle connections are
  kept to a bound, so a waiting line holds no thread, poller or socket of its own.
- **The wait for the card ends only by its grant,** a refusal of the master's or the caller going. While the master
  holds the demand in line, or cannot be reached, each reason it waits on is written to the journal. A master that
  answers `404` for the demand, one restarted, is asked a new one. `voice` placed on no node (`no-place`) and any
  other refusal of the master's fail the line at once, the demand it held given back.
- **Every demand the engine holds stands in its ledger** (`docs/store.md`, 「The folder」) from its asking until
  the master answers its give-back, `204` or `404`, or answers `404` for it by its id; a give-back the master
  refuses leaves it there.
- **The master is the truth at start.** Before any line of the new process asks, every demand the ledger holds
  is given back, and so is every demand the master holds whose work key is `voice:speech:<random>`, since no line
  of the new process holds one yet: what a process left behind, in the ledger or not.
- **A node out of reach is never quietly replaced by this machine's card:** the line fails, naming the node
  and what it met.

## What the engine calls

### A speech API

| Call | Route | Used for |
|---|---|---|
| a line's sound | `POST <address>/v1/audio/speech` with `model`, `voice`, `input` and `response_format` `opus`, or `pcm` for a speech stream, for each part of a line alerts are joined into and of a speech server | the sound of a line, written as it comes, in an `openai-speech` voice, `input` being its spoken words, and of a speech the speech server is forwarded (「The speech API」) |
| the models | `GET <address>/v1/models` | the speech server's models, listed as the speech API's |
| the voices | `GET <address>/v1/voices` | the voices installed on a node's speech server, for `GET /voice-servers` |

The address, the model, the voice and the key's file are the voice's own (`docs/voice-plan.md`, 「The voices」), so
any API of this shape serves. The key, where one is named, goes as the bearer. A non-2xx answer fails the line with
the address, the status and the start of the body; the synthesis asks no card for such a line.

A part of a line with alerts is asked as bare samples, which name themselves by no header of their own, so its answer is
held to them before any of it is heard, each check made as soon as it can be: its `Content-Type` once its head came, its
first 16 bytes, or all of a shorter answer, once they came, and then its length, its first 2,400 bytes (50 ms) being
waited for however they are cut. One that ends before them is refused, how many bytes came being told, since the words
asked are not in it. It is refused too where the type is a text's, JSON's or an encoded sound's (`audio/` `mpeg`, `mp3`,
`aac`, `mp4`, `webm`, `ogg`, `opus`, `flac`), and, whatever the type, where the bytes open an Ogg, WAV, FLAC or WebM
file, an MP4 by its `ftyp`, an MP3's tags, an MPEG Layer III frame or an ADTS frame of AAC in one or two channels,
whatever its original and copyright marks, or are all UTF-8 text holding no control character but tabs and line ends,
which samples near silence hold. An answer the first two refuse is not waited for, though its call stands open. A type
that is missing or none of these decides nothing. So with no type to tell it, AAC without ADTS heads, in three channels
or more, or in an ADTS frame whose channel configuration is 0, an MP4 that does not open on `ftyp`, and any other form
not named here are taken for samples, and an answer that stands still before its sixteenth byte is waited for on the
speech answer's clock, since so few bytes do not tell a text from quiet speech. A speech stream's `pcm` is handed on
unchecked.

The speech server is the one `[speech_server]` names, called on a voice node through that node's shell (「The speech
API」).

### A registered speech service

| Form | Hearing | Speaking |
|---|---|---|
| `openai`, `groq` | `POST <address>/v1/audio/transcriptions`, multipart | |
| `openai-compatible` | the same | `POST <address>/v1/audio/speech`, `response_format` `pcm` |
| `elevenlabs` | `POST <address>/v1/speech-to-text`, multipart | `POST <address>/v1/text-to-speech/{voice}/stream`, `pcm_24000` |
| `deepgram` | `POST <address>/v1/listen`, the WAV its body | |
| `cartesia` | | `POST <address>/tts/bytes`, raw `pcm_s16le` at 24 kHz |

A call follows no redirect. It comes to `service-key-refused` (401 or 403), `service-over-limit` (429),
`service-refused` (any other status), `service-slow`, `service-unreachable` or `service-bad-answer` (an answer
that holds no words, or no bare samples). What is told of it carries at most 300 characters of the service's words,
and neither its key nor its address.

### bmo-node

| Call | Route | Used for |
|---|---|---|
| a node's target | `GET /nodes/{name}/target` | how a voice node is reached: `kind`, then an ssh node's `host`, `port`, `user`, `keyPath?`, `shell?` and `sshArgs`, the arguments that open a batch SSH login ahead of the command, or a hub node's `hubAddress`, `hubTokenFile` and `agentName` |

A refusal of the node service is read as its own answer, `answered` false and a `refusal` carrying `code` and
`message`, and carried as the engine's failure.

### bmo-arbiter

The arbiter's master (its `docs/api.md`, 「Demands」).

| Call | Route | Used for |
|---|---|---|
| a demand | `POST /demands` with `serviceName` `voice`, `count` 1, `workKey` and `ref` | a card of `voice` for one forwarded speech line or one hearing: `201` granted, `202` waiting, `422` `no-place` where `voice` is placed on no node |
| the demands read | `GET /demands` | every demand the master holds: read once a second while any line waits, each waiting line's demand as it stands; read for a line's work key where its ask was not answered; and read once as the service starts, for the demands of `voice:speech:` work keys an earlier process left |
| a demand read | `GET /demands/{demandId}` | a line's demand as it stands where a read of every demand did not hold it; `404` alone is the master holding it no more |
| the demand given back | `DELETE /demands/{demandId}` | `204`, or `404` where it is given back already |

- **A granted card** is the first of `cards` on a demand `granted` with nothing `taken`; its `nodeName` is the
  node that speaks the line.
- **The master not reached,** an answer of 502 or 503 and an answer that does not arrive are all asked again a
  second later, however often.

### bmo-web

| Call | Route | Used for |
|---|---|---|
| members | `PUT` and `DELETE /relations`, `POST /relations/subjects`, `POST /relations/objects` and `POST /relations/check`, the relation `member` on `voice/speech-service:<id>` | who may use a platform speech service (「Speech services」) |
| sign-in | `POST /sumida/auth/session` with `username` and `password`, then `DELETE /sumida/auth/session` with the `bmo.sid` cookie it answered | the script studio's sign-in: a name and a password the account service takes are a login, a 401 is a wrong one; the studio keeps its own session after |

### bmo-artifact

The archive (its `docs/api.md`, 「Attachments」), called by the command alone, never by the service. The command
runs in the program that asks for it, a job or a supervisor, and every call names the owner that program acts for,
under the voice's key first, then the archive's token (「Who calls」): `Owner-Key` with the account `BMO_OWNER_ACCOUNT` holds in its environment, or `Owner-Unit`
with the organisation unit `BMO_OWNER_UNIT` holds, never both and never neither.

| Call | Route | Used for |
|---|---|---|
| the attachments | `GET /documents/{documentId}/attachments` with `limit` and `after`, page after page | finding the narration a document already keeps under its name |
| an attachment | `POST /documents/{documentId}/attachments` with `name`, `mediaType`, `role` and `content` in base64 | a document's narration, kept as its head sound (「Narrating a document」) |
| a replacement | `PUT /documents/{documentId}/attachments/{attachmentId}` with `mediaType`, `role` and `content` in base64 | a narration put anew in place of the one the document keeps under its name |

## The harness plugin

- **The MCP server is `bmo-voice mcp`,** on standard input and output. It calls the engine at the settings'
  address with the settings' token; `--address` and `--token` name them instead.
- **Its tools,** each a thin call of one route through the engine's own client:

| Tool | Route |
|---|---|
| `voice_voices` | `GET /voices` |
| `voice_synthesize` | `POST /syntheses` |
| `voice_synthesis` | `GET /syntheses/{synthesisId}` |
| `voice_transcribe` | `POST /transcriptions` |
| `voice_transcription` | `GET /transcriptions/{transcriptionId}` |
| `voice_script` | `POST /script-readings` |

- **The `bmo-voice` skill** says how they are used, beside which hosted tool makes which sound. A tool's failure carries the status,
  code and sentence of the refusal, or the sentence saying why nothing answered.

## The hosted tool

- **The tool host serves eight entries from the voice's own folder** (bmo-pocket's `docs/mcp-host.md`, 「Placed
  tools」): a session the shell guard keeps off every unit's loopback port, the chat agent among them, reads
  through `voice/servers` which voice nodes stand in the voice node list and whether their servers answer, since
  the tool host runs it outside every harness, and makes a sound of any words in any served voice through
  `voice/generate`, shows what the mechanical conversion makes of a line through `voice/convert` and sets a name's
  reading through `voice/reading_set`, and writes, reads and removes hearing corrections through `voice/hearing_learn`,
  `voice/hearings_learned` and `voice/hearing_forget`; and a worker whose role holds `room.send`, the producer among them, writes a finished
  synthesis's sound through `worker/voice_sound`. It is the folder `tools/servers/`, the crate
  `voice-servers-tool`, built into the release and placed before the flip for this service, with the capabilities
  its entries ask for allowed (`docs/deploy.md`).
- **`voice/servers`** asks for `room.tools`, is read-only and takes no arguments. **`voice/generate`** asks for
  `room.tools` and takes `voiceName`, `text`, and optionally `spoken`, `emotion`, `language` and the absolute `path`
  to write. **`voice/convert`** asks for `room.tools`, is read-only and takes `text`, and optionally `spoken` and
  `language`. **`voice/reading_set`** asks for `room.tools` and takes `written`, and `ko` and `en`. **`voice/hearing_learn`** asks for `room.tools` and takes `heard` and `meant`.
  **`voice/hearings_learned`** asks for `room.tools`, is read-only and takes no arguments. **`voice/hearing_forget`**
  asks for `room.tools` and takes `heard`. **`worker/voice_sound`** asks for `room.send`, takes a `synthesisId`, the `key` the synthesis was taken
  in under and the absolute `path` to write, and answers the path with the bytes written. Each entry names a
  manual placed beside the manifest (`servers.md`, `generate.md`, `convert.md`, `reading_set.md`, `hearing_learn.md`, `hearings_learned.md`, `hearing_forget.md`, `voice_sound.md`): its arguments, its answer and
  each refusal with what to do next; `generate.md` also says that the sound is not the caller speaking and how its
  file is sent into a room. The tool host keeps no clock on any call, which ends when the engine has answered. The executable speaks the tool host's call protocol 1 itself: one request on standard
  input, one tool result of text on standard output.
- **What `voice/servers` answers:** every page of `GET /voice-servers`, called through the engine's own client, as
  one line a voice server in the node list's order, with its node's name, its `state` and the voices installed on
  it; then a line saying where a line is spoken now (`docs/voice-plan.md`, 「Which road speaks a line」): on the
  voice server of the listed node the arbiter's master grants a card of `voice`, where any is listed, and, where
  none is, nowhere, since a synthesis fails and nothing speaks on the operations machine's card.
- **What `voice/generate` answers:** a sound of the words, made as any synthesis is (「Syntheses」) and tied to no
  briefing, no room and no line, so no listener plays it and nothing follows it as a speaker. It takes the words
  in through `POST /syntheses`, reads the synthesis every half second until it ends, and at most ten minutes, then
  writes its sound at `path` whole or not at all, the folders it names made and a file there replaced; where no
  `path` is given, at `generated-<synthesisId>.ogg` in the folder its caller's own ground holds (「Whose ground a
  call writes on」). It answers the
  path, the bytes written, the sound's length, the synthesis and the words the voice said. A voice no list holds is
  refused with the served voices named; a synthesis that failed or was stopped is refused with its `failure`; one
  still not ended after ten minutes is let go, its caller's clock ending it, and refused naming what it waits on.
- **What `voice/convert` answers:** the conversion of `POST /spoken-conversions` said as text, a line to each of the
  language, the converted words, what was changed with the rule of each, what was left with its reason, what the check
  found, and the words the voice would be handed. It speaks nothing and keeps nothing. A caller reads it before it
  sends words to speak, and sends what it wrote for the words left as `spoken` (`voice/generate`, `POST /syntheses`).
- **What `voice/reading_set` answers:** the row `PUT /voice-names/{written}` wrote, said as text; a reading the engine
  refuses is refused with its sentence.
- **What `voice/hearing_learn` answers:** the row `PUT /hearing-corrections/{heard}` wrote, said as text.
- **What `voice/hearings_learned` answers:** every page of `GET /hearing-corrections`, one line a row with its
  `heard`, `meant` and `hitCount`, or that nothing is learned yet.
- **What `voice/hearing_forget` answers:** the words of the row `DELETE /hearing-corrections/{heard}` removed; a word
  with no row is refused with the engine's sentence.
- **What `worker/voice_sound` answers:** the synthesis at `GET /syntheses/{synthesisId}`, then, where it is done
  and carries the given key, the bytes of `GET /syntheses/{synthesisId}/sound` written at `path` whole or not at
  all, the folders it names made where they do not stand and a file already there replaced. Only the caller's own
  line is written: a synthesis taken in with no key, or under another key, is refused, since the key is the
  caller's own name for the line. The path is held to stand inside the caller's own ground (「Whose ground a
  call writes on」). The sound is OGG/Opus, as the route answers it.
- **Whose ground a call writes on:** both entries that write a sound hold to one rule, the one every unit of the
  deployment that takes a caller's path stands on. The folder the sound's file stands in is opened and the way
  down walked from it, so nothing outward is followed, a link laid inside a folder leads nowhere out and `..`
  climbs nothing; the part file the sound is written into and the file it is moved over are names of that one
  folder. Whom a call acts for is read from the session record the tool host hands it, and whose folders those
  are the receiver answers (`GET /acting-account`, under `RECEIVER_ADDRESS` and `RECEIVER_TOKEN` from the call's
  environment or `env/receiver.env` under the data root, agency's key sent before that token, as bmo-receiver's `docs/chat-mcp.md` states where a
  placed tool finds it). No hand keeps the machine whole by an identity or a marker of its own: a hand naming a run's agent
  is answered for that agent, a hand naming none is answered for no supervisor, the account the receiver stands the
  deployment's own hand under, and a job's run is asked for the agent its seat names with no word of the job mark. Every
  caller reaches the folders of its own ground and nothing else: the home its isolation node runs as, the work folder of
  every agent its account owns, and the kept files, the pictures and the outbox of every room it stands in. A path beyond
  that ground is refused with one sentence that says nothing of the file (`path-outside`), the same sentence answering a
  path that stands, one that does not and one that runs out through a link. Where the ground cannot be read the call is
  refused (`ground-unknown`) before the engine is asked for anything, and no path is opened in its place.
- **Where a sound of a call's own stands:** where a call names no path the sound is laid as
  `generated-<synthesisId>.ogg` in the outbox of the room its run answers, which is where that room's files wait
  to be sent, or, where the run answers no room, in the agent's own work folder. A hand naming neither a room nor
  a run's agent has no folder of its own to take one, and the call is refused. A folder the receiver answered
  is made where it does not stand, for the answer says where that caller's work may stand and not that a folder
  already does, and every file below it is opened beneath it.
- **Its settings** are the file `BMO_VOICE_SETTINGS` names, else `settings.toml` under the link of the voice's
  deploy tree, `~/.local/share/bmo-voice/deploy`: the tool host runs the registry's copy of the placed folder,
  which stands in no release. Every entry calls the settings' address under agency's key, then with the settings' token (「Who calls」), and its entries
  that write take the data root the same file names, which is where the rooms' outboxes, the agents' work folders
  and the receiver's env file stand. The receiver is named no setting of the tool's.
- **What it refuses,** each as an answer marked as an error: settings or a token that do not read, with the
  sentence saying why; an engine that does not answer, or one that refuses, carrying the status, code and sentence
  of the refusal, or the sentence saying why nothing answered, as the harness plugin's failures do; an entry's
  arguments when they do not read, naming what is wrong; a synthesis that is not the caller's own or is not done,
  naming the key or the state; a path that is not absolute or could not be written, naming it; a path beyond the
  caller's own ground, in the one sentence that tells nothing of the file (`path-outside`); a caller's ground that
  cannot be read, saying so (`ground-unknown`); and a call of another entry, naming its own. It serves no resources, and a kind of request it does not answer ends the call
  unclean.

## The command line

`bmo-voice` serves the harness plugin, the document and the ear and mouth groups' first-class verbs: it
declares the nouns `listen`, `brief` and `brief-attach` when asked `nouns`, so the platform hands `bmo listen`,
`bmo brief` and `bmo brief-attach` straight to it.

| Word | What it does |
|---|---|
| `nouns` | answers `listen`, `brief` and `brief-attach`, one a line |
| `listen <file>…` | asks `POST /transcriptions` with `wait` for the files in `--language`, so stopping the command ends the transcription, and waits for it to end, however long it takes; prints what was heard, or the transcription as JSON with `--json` |
| `brief` | asks `POST /briefings` for a line spoken in `--voice` for the room `--chat`, of kind `--kind` (`summary`, `full` or `speech`), with `--text`, and optional `--spoken`, `--title`, `--emotion`, `--message` and `--plays`; waits for the engine to speak it, however long it takes, then prints its id, or the briefing as JSON with `--json`; one that ends `failed` ends 1 naming the briefing twice over and the engine's sentence for why it was never voiced, and one that ends `stopped` says it was stopped |
| `brief-attach <document> <file> [voice]` | speaks the text the file holds as a document's narration and attaches its sound to that document of the archive for the account or unit the calling program acts for, waiting at most `--within` minutes for the synthesis (「Narrating a document」) |
| `health` | asks the service the settings name for `GET /health`, with its token, and exits 0 where it answers ready, 1 where it answers otherwise or nothing listens; it waits for the answer however long it takes |
| `mcp` | runs the harness plugin's MCP server; `--address` and `--token` name the engine |
| `speech-check --voice <voice>` | has the voice speak a short, a middle and a long line through `POST /syntheses` and prints each line's first sound, whole time and stages beside the targets of `policy/voice.toml` (「The speech check」); ends 1 where a line is past a target or does not end `done`; `--json` prints the same as JSON |
| `openapi` | prints `docs/openapi.json` as the repository keeps it |

### The speech check

- **The lines are `data/ko/speech-check.toml`'s,** a short, a middle and a long one, spoken one after the other.
- **A line's first sound** is held to the target of its size in `[speech_check.first_sound_ms]`, counted from the
  synthesis being taken in to its `soundAt`; its whole time, from the check's call to the synthesis being done, to
  `total_ratio` of the length of its sound.
- **A line whose first piece was read or converted on the processor** (`timings.readDevice` or `timings.device`
  `processor`) is held to
  `processor_first_sound_ms` for its first sound and to no whole time: the processor makes no promise to keep up
  with the speech.

### Narrating a document

- **Whom it acts for:** the owner of the program it runs in, read from that program's environment:
  `BMO_OWNER_ACCOUNT`, an account's number, or `BMO_OWNER_UNIT`, an organisation unit's number, each counted only
  where it holds a value. The archive is called for that owner (「bmo-artifact」). A program that holds neither,
  holds both, or holds one that is not a decimal number is refused before anything is asked, the sentence saying
  the program acts for no account or unit, or which variable does not read.
- **What it asks:** `POST /syntheses` for the file's text, in the voice named, else the settings' narration voice
  (「Settings」); with neither it is refused before anything is asked. The text is the written words, and the engine
  derives what the voice says (「The spoken words」).
- **How long it waits:** it reads the synthesis every half second until it ends, and at most `--within` minutes,
  60 where absent, from the moment it was taken in. A synthesis that has not ended by then is let go: the command
  ends 1 with a sentence naming the synthesis, its state, how long it waited and what it waits on, and the
  caller's clock ends the synthesis once it goes unread (「The clocks」). A read the service does not answer is
  told and asked again within the same span; a refusal ends the command.
- **Where it stands while it waits:** on standard error, a line naming the synthesis, its state, the time waited
  and what it waits on, `waitingOn` as the engine says it: once as it is taken in, each time the state or what it
  waits on changes, and again every five minutes while neither changes.
- **What it attaches:** once the synthesis is `done`, its sound, named `narration-<language>.ogg` for the language of
  the voice, typed `audio/ogg`, with the role `head`, the archive's word for a sound a reader plays at the
  document's head (「bmo-artifact」). Where the document already keeps a file of that name, the sound replaces it
  under its number through `PUT /documents/{documentId}/attachments/{attachmentId}`; otherwise it is attached
  through `POST /documents/{documentId}/attachments`. It prints whether it attached or replaced, the attachment's
  id and name, the sound's bytes and length and the document's number.
- **How it ends:** 0 once the sound is attached; 1 with the reason on standard error where the program acts for no
  account or unit, the synthesis failed or was stopped, the wait ran out, or the archive refused, a document its owner
  does not reach or may not rewrite among its refusals.

## The policy

`policy/voice.toml` holds the engine's own policy values, read once at start: `emotions`, the emotions a voice may be
asked to speak with; `engines`, the engines a served voice may belong to (`openai-speech`);
`token_prefix`, what every token the voice makes as a credential opens with (`sk-bmo-`, 「Tokens」); and `clocks`, the
spans of the clocks that end a synthesis (「Syntheses」, 「The clocks」) or a transcription (「Transcriptions」) and of each
call to a voice node: `caller_gone_seconds`, `transcription_seconds`, `node_answer_seconds`,
`speech_answer_seconds`, `service_answer_seconds`, and the name table's `names_first_wait_seconds`, `names_longest_wait_seconds` and
`names_tries`; and `speakers`, how speakers are told apart: the `model` the embeddings come from, the cosine `threshold` and
`margin` a speaker must clear to be taken for a registered person, `talk_threshold`, the cosine an utterance must
reach against a voice of its talk to join it, `min_seconds`, the shortest sound that is judged,
`part_min_seconds`, the least a voice itself says in a part of a live talk for the part to be embedded,
`expected_threshold`, `expected_margin` and `settle_seconds`, by which a live voice is named an expected person,
`sure_threshold`, the score a part is sure to be its person's at,
`talk_forget_minutes`, how long a talk nobody spoke in is kept, and `talk_utterances_most`, the most utterances a talk
keeps to learn from; and `talk`, how a live talk is heard: `partial_new_ms`, the new sound a part's words are heard
again for, `judge_again_ms`, the time between two judgings of a pause, `card_hold_seconds`, how long the card stays
held after the last voice, and `early_pause_ms`, `early_probability` and `probability`, the probability of an ended
turn that ends a part, `early_probability` in a pause shorter than `early_pause_ms` and `probability` in a longer one.
And `live`, what the diarizer of a live talk is fed: `step_ms`, the new sound between two hearings, `memory_seconds`,
the latest speech heard again, `voice_memory_seconds`, each voice's latest speech heard again whatever its age, and
`tail_ms`, the sound just before the new one.
The same table holds how a talk's other sounds are told (「Spoken talk」): `sound_every_ms`, `sound_window_ms`,
`sound_least_ms`, `sound_starts`, `sound_ends`, `sound_ends_after_ms`, `sound_told_after_ms`,
`sound_again_after_seconds` and `sounds_most`.
No route serves them; the voices list the emotions, and a synthesis
outside them is refused.

The speaker model is the CAM++ model of 3D-Speaker, run by the service in its own process on the processor, as the turn model
is. `install.toml` (`speaker-model`) exports it with `synth/speaker-export.py`, front end included, to the one ONNX file
`voice/speaker/speaker-model.onnx` under the data root, checked against the maker's pipeline.
A sound's speaker is a registered person where the best cosine score reaches the `threshold` and stands `margin` over
the next person's. Each judged utterance joins the voice of its talk it reaches the `talk_threshold` against, else begins one.
A voice an utterance of which was judged or learned as a person's is that person's for the rest of the talk, so a later
utterance of it is theirs below the `threshold` too; any other is an unknown voice, numbered within its talk from 1, its
number never given to another. A talk keeps the embeddings of its latest `talk_utterances_most` utterances, the oldest
let go first. Voices and utterances are held in memory only and forgotten with their talk.

A live talk's two models run in the same process. `install.toml` (`live-models`) makes each into one ONNX file that
takes samples with `synth/live-export.py`: `voice/live/diarizer.onnx`, which tells for every 10 ms which of eight
voices speak, and `voice/live/sounds.onnx`, which answers the probabilities of the AudioSet classes.

## Settings

The service and the command read one TOML file, `settings.toml` at the top of the release or the file
`BMO_VOICE_SETTINGS` names; the hosted tool reads the same file through the deploy tree's link (「The hosted
tool」).

| Key | Meaning |
|---|---|
| `listen` | where the service listens |
| `address` | the service's own address, as the command and the plugin call it |
| `token_file` | the file under the data root's `env/` holding the service's token, taken beside each unit's own key |
| `database` | the address of the engine's own database (`docs/store.md`) |
| `data_root` | the runtime data root; everything the engine keeps stands under its `voice/` folder |
| `synth` | optional, the folder of the engine's Python side, `synth/` where it is not in the release |
| `[units.node]` | `address` and `token_file?` of the node service |
| `[units.arbiter]` | `address` and `token_file?` of the arbiter's master, which grants every forwarded speech line its card |
| `[units.web]` | `address` and `token_file?` of the account service the script studio signs in against |
| `[speech_server]` | optional, the speech server on every voice node, which the speech API forwards every model to: `address`, its base address on each node's loopback (「The speech API」) |
| `[units.artifact]` | optional, `address` and `token_file?` of the archive a narration is attached to; `brief-attach` is refused while none is named |
| `print_key_file` | optional, the file under the data root's `env/` whose token the voice prints are sealed under (「Voice prints」); where none is named, no print is kept |
| `[narration]` | optional, `voice`, the voice `brief-attach` speaks in where its caller names none |
| `[studio]` | optional, the script studio's deployment values (`docs/script-studio.md`, 「Access and service」) |

Every token stands in its own file under the data root's `env/`, never in the settings, a log, a command
line or an environment variable.

### Tokens

Every token the voice's side makes as a credential is the policy's `token_prefix`, `sk-bmo-`, followed by random hex,
so a secret-shape sweep finds it by its prefix alone. One made before as bare hex keeps working: every reader
compares the whole value or checks only that the file is private and not empty.

- **The service's bearer,** the installer's token `voice.service` (`env/voice.token`), is rotated to the new
  form by `bmo install --rotate voice.service`, which makes it anew, carries it into the settings files holding the
  old value (the console's among them) and restarts the services reading it.
- **The speech server's token,** `voice/speech.token` under the data root (`docs/voice-plan.md`, 「The speech
  server」), is rotated by removing that file and running `bun scripts/voice-speech.ts push` from the deployment's
  tree: the push makes it anew and carries it to every voice node, restarting each server.
- **The print key,** the installer's token `voice.print-key` (`env/voice-print.key`), seals the voice prints. Making it
  anew leaves every print sealed under the old one unopened, which reads as no registration: the people register again.
- **A studio session's token** (`docs/script-studio.md`, 「Sign-in and sessions」) needs nothing: one opened before
  keeps working until it ends.

## The script studio

The script studio has its own server and screen (`docs/script-studio.md`). It is not part of the engine's
upstream API: its screen speaks a language pack the repository holds, its API refuses with its own codes,
and its server calls the engine's synthesis and reading rules through the crate rather than HTTP.

## Versions

- **The version is the set's,** read off the git tags when a build is made, as bmo-chat's `docs/conventions.md`
  「Versions」 states: the testbed hands it to the build as `BMO_VERSION`, and the health, the MCP server and
  `bmo-voice --version` answer it. The boundary is the one of the release its commit is tagged with.
- **A version moves only at a release the owner declares,** which tags the commit and makes none; a change to
  the boundary moves none by itself, and a deployment is told apart by its commit.
- **The root manifest's workspace version is a placeholder** that never moves, and the OpenAPI document's
  `info.version` names it.
