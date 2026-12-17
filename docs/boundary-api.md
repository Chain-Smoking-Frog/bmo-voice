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
- **A byte answer** is a member's `sound`, carries OGG/Opus, and honours `Range`.
- **The engine knows no agent, no owner and no worker.** Who a caller speaks for is its own business, and nothing
  the engine does turns on it past the door (「Who calls」). A briefing carries the room and the line its caller names, as the numbers the
  caller gives, which the engine keeps and matches on and never reads into. A line may carry `askedBy`, who its
  caller says asks it, an opaque name the engine keeps as given and hands on unread as the asker of the slot its
  spoken words are derived on (「How the engine derives the spoken words」), so the pool's role may follow that
  asker; the engine never matches on it, checks it or reads it into anything else.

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
| `synthesis.ended` | the synthesis, state `done`, `failed` or `stopped` |
| `transcription.ended` | the transcription, state `done` or `failed` |
| `voice.changed` | a voice as `GET /voices/{voiceName}` answers it |
| `briefing.created` | the briefing as `GET /briefings/{briefingId}` answers it, state `waiting` |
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
- **The cursor is the last voice's `name`.** A name no voice holds is answered 404 `not-found`.
- **The emotions are the engine's policy values** (`policy/voice.toml`, 「The policy」), the same for every
  voice, each one English word: `neutral`, `happy`, `sad`, `surprised`, `angry`, `sleepy`, `laughing`,
  `worried`, `hurt` and `straining`. A name in any other language, as any name outside them, is refused.

## Syntheses

| Route | Body or query | Answer |
|---|---|---|
| `POST /syntheses` | `voiceName`, `text`, `spoken?`, `language?`, `emotion?`, `style?`, `seed?`, `key?`, `askedBy?` | 201, the synthesis; 200, the one its `key` already names |
| `GET /syntheses/{synthesisId}` | | one synthesis |
| `GET /syntheses/{synthesisId}/sound` | | the sound, OGG/Opus, with `Range` |

- **A synthesis:** `id`, `voiceName`, `text` (the written words), `spoken` (the words the voice says, null until
  they stand; 「The spoken words」), `emotion`, `key` (the caller's key, null where none was given), `askedBy`
  (who the caller said asks the line, null where it named none), `state`, `wait`, `waitingOn`, `failure`,
  `durationMs` (null until done) and `createdAt`.
- **A synthesis is answered at once;** the speaking runs apart, on the voice server of the card the arbiter's
  master grants it (「The voice servers and the card」) or by the speech API its voice names (「A speech API」), and
  the caller reads the member again until its state is `done` or `failed`. `done` carries `durationMs`, the sound's length read from its Ogg pages; a sound whose length cannot be read fails
  the synthesis, naming its file.

### Its states

```mermaid
flowchart TD
  T[taken in] --> W[waiting]
  W -->|card granted, or speech API asked| S[speaking]
  S -->|the node's arbiter gives no place| W
  S -->|sound kept| D[done]
  W -->|refused, caller gone| F[failed]
  S -->|node silent or still, API refused or silent, caller gone| F
  W -->|its briefing stopped| X[stopped]
  S -->|its briefing stopped| X
```

- **`waiting`:** taken in, its spoken words being derived or its card not yet granted.
- **`speaking`:** its card is granted and the line is on that card's node, or the line is asked of its speech API.
- **`done`:** its sound stands. **`failed`:** it ended without one, and `failure` says why.
  **`stopped`:** its briefing was stopped before it ended (「Briefings」); it has no sound and is never spoken again.
- **`done`, `failed` and `stopped` are ends:** a synthesis that reached one never moves again.

### What it waits on

- **`wait` says what a synthesis that has not ended waits on,** and is null on one that ended:
  - `on`: `words` while its spoken words are derived, `demand` while its card is not granted, `node` once the
    line is on the node of the card granted, `speech` once the line is asked of its speech API, the synthesis asking
    no card for it;
  - `node`: the node of the card granted, null before;
  - `demandId`: the master's demand the line holds its card by, null before the grant;
  - `since`: when the synthesis began to wait on what it waits on now.
- **`waitingOn` is an English sentence saying the same,** for a person or a log:
  - while its words are derived, how the derivation stands (「How the engine derives the spoken words」), and while
    it waits for a slot of the pool, which try of how many stands in the role's line and what agency holds it for;
  - while its card is not granted, that the card is being asked of the master until it first answers, then the
    master's reason (every card in use, a card held by a claim or a lower tier, the service starting), its place in
    the line, or the master not reached;
  - once the line is on its node, that node and where the line stands there: asked of the node, behind another
    line on its voice server, waiting for its turn on the card, waiting for room on the card for the model,
    loading the voice, the piece it speaks of how many, its sound carried back;
  - once the line is asked of its speech API, that it is, with the API's address.
- **Both are this process's:** a synthesis taken up by a new process names its wait again as that process waits.
- **`state` and `wait` are answered as one:** a synthesis that has not ended is `speaking` while its `wait` is on
  `node` or `speech` and `waiting` while it is on anything else, in the same answer, whatever moment the read falls on.
- **`failure` is an English sentence saying why a `failed` synthesis ended,** naming the node, the stage and the
  clock where one of them ended it, or `its reason was not kept` where the engine never held one; null on every
  other.

### The clocks

Five clocks end a synthesis that nothing else would end. Their spans are the policy's (「The policy」).

| Clock | Span | What it bounds | `failure` |
|---|---|---|---|
| the caller's | `caller_gone_seconds`, 120 | a synthesis taken in through `POST /syntheses` or `POST /v1/audio/speech` that its caller has not read for the span | its caller has gone, not having read it for the span |
| the node's answer | `node_answer_seconds`, 60 | each call the line makes to reach its node: the node service's target for it, and each command on the node's shell | the node, and that it did not answer within the span |
| the node's progress | `node_still_seconds`, 600 | a line on its node that stands still: its stage on the voice server unchanged and no line of that server moving | the node, the stage the line stood at, and the span |
| the speech answer's | `speech_answer_seconds`, 600 | the whole of one call of a speech API, its sound read to the end | the API's address, and that it did not answer within the span |
| the spoken words' tries | `spoken_first_wait_seconds`, 5, doubled up to `spoken_longest_wait_seconds`, 300, over `spoken_tries`, 10, with `spoken_same_cause_tries`, 3 | a line whose spoken words are derived: how long its try may stand in the pool's line for a slot and the wait after each try that failed — one span, serving both — how many tries fail before the line does, and how many tries in a row the same cause is asked again before the line is given up on (「How the engine derives the spoken words」) | that its spoken words did not stand after so many tries, and why the last one failed; where the road refused one cause on try after try, that the rest of its tries were not asked |

- **A caller reads its synthesis** by `GET /syntheses/{synthesisId}`, by its sound, or by a `POST` naming its key;
  each read starts the caller's clock again, and a `POST /v1/audio/speech` waiting for its sound keeps reading it.
  A synthesis taken in starts it, and so does one taken up as the
  service starts. A briefing's synthesis has no caller's clock: its caller is the room, and its end is the
  stop's (「Briefings」).
- **Nothing else bounds a synthesis.** A wait for the card ends only by its grant, a refusal of the master's, its
  caller's clock or its briefing's stop; a line on its node that keeps moving is spoken however long it is.
- **A synthesis a clock ends** gives back its card, ends the call on its node, and is told as `synthesis.ended`,
  state `failed`, its `failure` saying which clock and why.

### What the journal says

- **The service writes a line to its journal for each synthesis** as it is taken in or taken up, each time what
  it waits on changes in kind (its words, its card's reason, the node granted and the line's stage there), and
  as it ends `done`, `failed` or `stopped`. Each line opens with `voice: synthesis <id>` and names the node and the
  demand where they stand; a piece of a long line does not take a line of its own.
- **The line of its end says where it stood:** one a clock or its stop ends names the node and the demand its
  line was on, or what it waited for where it had no node yet (its spoken words, its card); one its node failed
  names that node in its reason.
- **The line of its taking in names the stage its spoken words came from,** where they already stand: its caller's own
  words, the rules' own words where the mechanical conversion settled every word of the line, or that its words are
  left for the review.
- **No line of the journal carries the words** of a synthesis.

### Taking a synthesis in

- **`text` must hold something to say,** in at most 10,000 characters, and a `spoken` given holds at most 30,000;
  either longer is answered 400 `bad-request`. A `spoken` given that holds nothing, or that fails the check, is
  answered 422 `unconverted-run` (「The spoken words」). A voice no list holds is answered 404 `not-found`; a voice
  that is not served is answered 422 `retired-voice`; an `emotion` outside the voice's is answered 422
  `unknown-emotion`. `style` and `seed` are laid over the voice's row for this one synthesis.
- **A line the conversion settles is spoken from the moment it is taken in.** Where the caller gave no `spoken`, the
  mechanical conversion left no word, and the converted words pass the check, those words are the line's `spoken` in
  the answer, the line asks its card at once, and no model is ever asked about it (「The spoken words」).
- **A delivery instruction is written in English.** Whatever its source, the row's own or a synthesis's `style`,
  it is handed to the voice server in English: one holding a letter outside the Latin script is put into English
  through the gate (「bmo-gate」) as the line is asked of its node, and the line's `text` and `spoken` stay as
  written. Nothing is refused for its language.
- **A line taken in is spoken whatever its length.** Its voice server is handed the spoken words whole and speaks
  them piece by piece into one sound (`docs/voice-plan.md`, 「What a long line takes of the card」); no line within
  the bounds above is refused or cut off for its length: the node's clocks bound a node that does not answer or a
  line that stands still on it, never a line that keeps moving (「The clocks」).
- **The sound** is answered only once the state is `done`; before that, and where a failed synthesis left
  none, 404 `not-found`. A sound is kept under the data root, never in the database.
- **A line a stopped process left is taken up by the next.** As the service starts, every synthesis still
  `waiting` or `speaking` is spoken again from its words, in the language it was taken in with, its spoken
  words derived where none stand, and a briefing spoken by it is ended and told as its synthesis ends. One whose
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
server any other way.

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
- **Three stages make them: the script, the mechanical conversion, and the review.** The written words are the script
  the line's own reading rules made of what its caller sent (「Script readings」, `docs/voice-plan.md`,
  「A line is spoken as a script」). The mechanical conversion (`docs/voice-plan.md`, 「The mechanical conversion」)
  then puts in every reading the voice name table agrees for the line's words and says every figure its own rules
  settle, by code, with no model asked and nothing handed over. The review mends the words the conversion could not
  say, with judgement, and answers only the words it reads otherwise (「How the engine derives the spoken words」). Code
  puts each of those in place of the word it names and holds the line it gives to the check. Every road a line is
  spoken on runs the three in this order: a synthesis's, on the words it takes in, a briefing's, on the script its
  reading rules made of them, and a line an earlier process left, on the words its row keeps. Where a caller writes
  `spoken` itself there is no review, but its words stand to the check against what the conversion made.
- **What code settles, code settles, and no model is asked for it.** A line whose conversion left nothing and whose
  converted words pass the check is spoken as they stand: they are its `spoken` the moment it is taken in, no slot of
  the pool is asked and no model sees the line. Any other line goes to a model on its converted line, and the table is
  never handed to it. Context still decides what only context decides: how a name no row holds is read, and what a
  web address, a path or a piece of code is said for. The engine's reading rules (「Script readings」) unfold markup
  into the written words and never read them.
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
- **The check is held against the line as the mechanical conversion gave it,** whatever wrote the spoken words: the
  review's answer, a caller's `spoken`, and the conversion's own words alike. A word the table or the figure rules
  settled is therefore looked for as the code wrote it, and an answer that says it otherwise does not stand. Nothing
  the check refuses is mended by the engine.
- **A `spoken` a caller passed stands to the same check as the review's answer does,** so no caller speaks a line over
  the owner's row or leaves a figure unsaid. One that fails is refused 422 `unconverted-run`, the sentence naming the
  first word that failed and what it holds, so a caller that claims to have converted a line and did not is caught; it
  corrects that word and asks again. Where the caller's own written words are what failed, the sentence names its word
  rather than the reading the engine's conversion put in its place. An answer of the review's that fails is asked
  again, naming the word it failed on.

## How the engine derives the spoken words

- **Only what the mechanical conversion cannot say reaches a model.** Every line taken in without `spoken` is
  converted by code first (`docs/voice-plan.md`, 「The mechanical conversion」), and where it left no word and the
  converted words pass the check, those words are the line's spoken words themselves: no slot is asked, no session is
  started and nothing of agency is held for the line. Every other line goes to a model on its converted line, and the
  voice name table is never handed to it: the readings the table agrees and the figures the rules settle already stand
  in the words it is given, and its answer is held to the check against them.
- **On a slot of agency's co-worker pool,** asked for the role `[spoken]` names in the settings,
  `transliterator` where they name none, on the road its role's order picks, or on the provider and model they
  name where they name the two together. The role is a registration of agency's (its `docs/agent-roles.md`) and
  must stand there; the engine creates none.
- **For the line's asker,** the slot naming as its `askedBy` the `askedBy` the line was taken in with, and none
  where it named none, a line an earlier process left taken up with the asker it was taken in with. A role whose
  agents follow their asker, the transliterator as agency seeds it, so goes out on the road of the supervisor
  that asked the line, and on its agents' own where that road cannot answer or no asker is named (agency's
  `docs/role-agents.md`, 「An agent that follows its asker」); a road the settings name stands over the asker's.
- **In one role's session for the whole derivation,** started on the slot once it is let in, so the session
  runs as the slot's role on the provider, model and effort the slot was let in on; on the runner line
  `[spoken]` names, `search` where it names none, its instructions the engine's own (`prompts/spoken-words.md`)
  and no tool allowed. Each try is one send in it, handing the model the line's language, the script as its written
  words stand, the line as the conversion gave it, the list of what the conversion changed with the word it put in
  each, the list of what it left with the reason each was left, in a Korean line the language's examples of runs
  written as they sound (`data/ko/voice-script.yaml`), and, where the answer before failed the check, the word it
  failed on; the name table is never handed over, and a send names no road of its own. Each send goes out under a
  run name no other try carries,
  `voice-synthesis-<synthesisId>-spoken-<drawn>-<try>`, its middle a number drawn for the derivation and its end the
  try's count, so a stop agency puts to one send refuses no other. The session is ended and the slot given back once the spoken words stand; a slot or a
  session agency no longer holds is given up and a new one asked, and no try leaves a session of its own
  standing.
- **What the engine writes into that request is English,** whatever the line's language: its instructions, its
  headings, the names of the fields the answer is asked to hold and the sentence asking for it. Only what the line
  itself carries stands in its own language, and it is handed as material and never as an instruction: the written
  words, the converted words, what the conversion changed and what it left, the examples of runs written as they
  sound, and the word a last answer failed on.
- **A send that ended with no answer is no answer to read.** Agency answers a send's end with its `outcome`
  and, where it has one, its `reason`; a send that wrote nothing and whose outcome is not `answered` — one
  that failed, or was stopped — is a try that did not answer, said with that outcome and reason, and its
  session and slot are given up, so the next try stands on a new session.
- **Agency binds the slot to the session** as it starts it, so the slot stands for as long as the session does
  and is given back with its end (agency's `docs/role-slots.md`, 「The line」); the engine binds nothing itself,
  and its own give-back after the session's end finishes a slot agency may already have given back.
- **Every reading the table agrees is in the words before the model is asked.** The conversion puts a row in where it
  says a whole word, matched as the table keys it: a spelling is held where nothing that is a letter or a figure stands
  before it and no roman letter or figure follows it, so a Korean particle may be written onto one and a spelling
  holding a hyphen, a dot, a space or a number is matched as the table keys it; matches are made without regard to
  case, and where two spellings stand at one place the longer is taken, so a name that holds a shorter one inside it is
  matched whole. A row whose reading the check refuses for its own spelling goes into no line, and where more than one
  reading is right for a word none goes in. What the conversion leaves stands in the line as it was written, and that
  is what the model reads with its own judgement: a name no row holds, an address, a path or code, a figure the rules
  do not settle, and a figure of an English line. The owner's row is the first word: the review may read a settled
  word otherwise where the line's context asks it, and nothing it answers then writes into the row.
- **The review answers only its corrections,** each as `written`, one word of the converted line exactly as that line
  holds it, and `said`, the whole word to say in its place, its particle written onto it included. An empty `said`
  leaves the word out. It names nothing else, and every word it does not name is spoken as the conversion wrote it.
  Code puts each correction in place of every word of the line that stands as the word it names, and an answer whose
  correction names no such word, or names one the conversion neither left nor wrote, does not stand.
- **The line the answer gives is the line that is spoken, and stands to the check.** Each correction is held first to
  the rule a reading stands to: what it answers must say the figures of the word it replaces as those figures are
  read, and hold nothing a voice cannot say (`docs/voice-plan.md`, 「How names are said」). The line they give is then
  held to the bound every line's spoken words are held to and to the check's letters and marks, so a left word the
  review passed over, an address still written with its slashes, or a figure still standing as a digit fails the line.
  A correction that says a settled reading otherwise says it for that line alone.
- **What fails is asked again in the same session, and no oftener.** A correction that names nothing of the line, one
  the reading rule refuses, and a line the check still finds unsayable are each an answer that failed: the next try
  names the word and asks again in the session that stands, on the tries and the waits every other failure is asked on
  (「The clocks」). A review that mends nothing answers an empty list, and the converted line is then spoken as it
  stands, where it stands speakable at all.
- **The conversion is run once for the line,** before its first try, and every try of that line hands the model and
  holds its answer to that one converted line, so a retry asks the same words again whatever the answer that failed
  said. A name table that will not answer is a try that failed and is asked again, as every other wait is. Where a line
  stands with no conversion kept, one an earlier process left among them, its speaking runs the conversion then, and
  what it gave is kept as the line's record and handed on as the words the next stage works on.
- **A template of `data/<language>/voice-script.yaml` that does not fill fails the line, naming the template and the
  file,** where the line is taken in (answered 500 `failed`) and where its derivation runs (the synthesis fails at
  once, with no try asked again); it is never read as a word that is no figure.
- **What each stage gave is kept with the synthesis's row** (`docs/store.md`, `voice_syntheses`): the converted line,
  what the conversion changed and what it left, what the review answered for a left word, what the check last refused,
  and which stage's words the voice says. It is the engine's own record and none of it is answered to a caller.
- **A word the review reads becomes the table's reading of it,** so the next line says it by the conversion with no
  model asked. A correction writes a row where, and only where, the conversion left its word because no row and no
  rule of the engine's said how it is read, and the word is a name. A figure the rules left unread is read for this
  line alone, since more than one reading of a number may be right and the line says which. The row is keyed to the
  word's spelling, which is the word with the Korean and the sentence's own ending taken off its end, and is read with
  the same ending taken off what the review answered. Nothing is written for a word left as an address, a path or code,
  for one whose row says nothing in the line's language on the owner's word, or for an identifier, a run of seven or
  more hexadecimal characters holding a figure that names one commit or one digest and is never read again. A correction of a word the conversion
  wrote is the line's own reading: it overwrites no row, and stands in the synthesis's record, where a row corrected
  again and again is to be seen and mended by its owner (`scripts/voice-names.ts --set`).
- **A spelling the table holds is never written over** by what a review answers: the owner's correction of a row wins
  from then on. The one row a review does write over is one whose own reading the check refuses, and only while the row
  still holds that refused reading; the review's reading then takes it, as it takes the word of a line left unread
  because of it.
- **A slot waits in its role's line while the engine asks for its admission,** again every two seconds: the line
  lets in only a request whose owner is asking now. Each admission
  answers the request's `state`: `waiting` or `reserved` is asked again, `active` is let in, and `released` or
  `cancelled` is a request given back, whose
  `endedBy` and `outcome` say who gave it back and why, and which is never asked about again. While it stands
  there the engine reads the request by its token, and the `heldFor` it answers — that nothing can carry the work
  on the road it was asked on, and when that road reopens — is told as the synthesis's `waitingOn` as it stands,
  so a line the pool cannot place names its own blockage rather than saying nothing. A slot not let in within the
  span its own try is waited for (「The clocks」) is given back, and its try has failed naming what held it; the
  next try asks a new slot under a key of its own.
- **A slot's owner is its synthesis,** `voice:synthesis:<synthesisId>`, and its request key that owner and a
  number drawn at random for the ask, so no key a given-back request spent is asked again, by this process or
  the next. A slot waiting while agency is not reached is asked about again while its try still stands, and is left
  for a new one only once that try is spent; one agency no longer holds, or given back before it was let in, is
  dropped and a new one asked under a key of its own.
- **Agency is the truth at start.** Before the lines an earlier process left unspoken are taken up, everything
  the owner of each such synthesis holds is given back (`DELETE /slot-requests?owner=`): every slot it asked,
  waiting or let in, and every session agency bound one of them to. A slot a process that is gone left holds
  no place of the role's cap, and the engine keeps no list of the slots it holds.
- **Derived spoken words hold at most 30,000 characters,** the bound a caller's `spoken` is held to; a longer
  answer does not stand and is asked again, as one that fails the check is.
- **A try that fails is asked again, each wait longer, and the tries are counted.** An answer that fails the check,
  one that does not read, a send that ended with no answer, a slot or a session agency refuses, a slot not let in
  within the span its try stands for, agency not reached and no agency named are each a try that failed, asked again
  after the spoken words' clock's wait (「The clocks」): five seconds for the first try and the wait after it, twice
  as long for each one after, and never longer than five minutes. The same span serves both, so the tries bound a
  road that cannot carry the work as surely as they bound an answer that will not stand. While it waits, `waitingOn`
  says which it was, why, which try of how many it was and how long the next is waited for. Spoken words that stand
  are kept as the synthesis's `spoken`, and its card is asked after.
- **A cause the road has already refused is asked three times over, no further.** A try that failed because the road
  would not carry it — its send ended with no answer, a slot or a session agency refused, or no agency is named —
  whose own sentence comes back unchanged for `spoken_same_cause_tries` tries running ends the line there, its
  `failure` naming that cause and saying the rest of its tries were not asked, and what the try holds of agency
  given back. It is not a wait: the road answered, and answered the same way. What is a wait is asked again to the
  full count of tries, however often its words repeat — agency answering nothing at all, including a gateway that
  could not carry the call, a slot the pool's line has not let in, and an answer of the model's that did not stand,
  whose next ask names the word it failed on.
- **A line whose tries are spent fails.** Once the tenth try has failed, its session is ended, its slot given back,
  and the synthesis fails as a clock ends one, its `failure` saying that its spoken words did not stand after so many
  tries and why the last one failed.
- **A derivation ended from outside gives back what it holds.** A synthesis stopped, or ended by its caller's clock,
  while its spoken words are derived has everything its owner holds of agency given back
  (`DELETE /slot-requests?owner=`), the slot and the session of the try it was ended under among them.

## Briefings

| Route | Body or query | Answer |
|---|---|---|
| `POST /briefings` | `voiceName`, `text`, `spoken?`, `language?`, `chatId`, `messageId?`, `kind`, `title?`, `emotion?`, `plays?`, `key?`, `askedBy?` | 201, the briefing; 200, the one its `key` already names |
| `GET /briefings` | `chatId?`, `messageId?`, `kind?`, `awaitsLine?`, `after`, `limit` | a page of briefings, newest first |
| `GET /briefings/{briefingId}` | | one briefing |
| `POST /briefings/{briefingId}/line` | `messageId`, a number or null | the briefing |
| `GET /briefings/{briefingId}/sound` | | the sound, OGG/Opus, with `Range` |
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
  synthesis in the named voice, `spoken` its spoken words where the caller gave them and derived where it did
  not (「The spoken words」), spoken on its voice's road as any synthesis is (「Syntheses」). `text` is the script, and the
  `askedBy` the caller names is its synthesis's (「Conventions」). Its `state`,
  `durationMs` and `failure` are its synthesis's, and `synthesisId` names it, whose `wait` and `waitingOn` say what
  it waits on; the `failure` a briefing carries is its own sentence for why it was never voiced, naming where it
  ended — its spoken words never standing, or the line on its node — so its caller, which owns what the room hears
  of those words, is told without reading past it. `text` must hold something to say, within a synthesis's bounds (「Syntheses」); a `spoken` that is empty or
  fails the check is 422 `unconverted-run`, a voice no list holds is 404 `not-found`, a voice that is not served is
  422 `retired-voice`, and an emotion outside the policy's is 422 `unknown-emotion`.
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
  moment it was stopped; its speaking is ended where it runs, its card given back, what a derivation of its spoken
  words holds of agency given back (「How the engine derives the spoken words」), and no sound of it is served. Each is told as `briefing.ended`, its synthesis as `synthesis.ended`, and then one `briefings.stopped`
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
| `POST /v1/audio/speech` | `model`, `voice`, `input`, `response_format?` | 200, the line's whole sound, `audio/ogg` (OGG/Opus), once it is spoken |
| `GET /v1/models` | | `{"object": "list", "data": [...]}`, each model its `id`, `object` and `owned_by` |

- **The model picks the road.** `fish-s2-pro` is the engine's own; every other model is forwarded to the speech
  server `[speech_server]` names, with the same `model`, `voice` and `input`, and its sound is answered as it came.
  Where no speech server is named, another model is answered 400 `unknown-model`. The speech server's 400 is
  answered 400 `bad-request` and its 404 is answered 404 `not-found`; any other failure of it is 500 `failed`, the
  sentence naming the node and the address.
- **A forwarded line holds a card of `voice`** (「The voice servers and the card」): the engine asks the master a
  demand with the work key `voice:speech:<random>` and a reference naming the voice, waits for its grant, and speaks
  the line on the speech server of the granted node. The demand is given back once the line ends, and as the caller
  goes, while the card is waited for too. A refusal of the master's is 500 `failed`.
- **The speech server stands on every voice node** and listens on the node's loopback, `address` being the address
  as the node sees it, so every call goes through the node's own shell: `curl` there sends the body under the node's
  own copy of the token, `~/.config/bmo-voice/speech.token`, and the answer is carried back in slices. Each command
  answers within the node's answer clock, the call as a whole within the speech answer's clock, and a call let go of
  is ended on the node. A node out of reach is 500 `failed`, naming it.
- **A `fish-s2-pro` line is a synthesis** (「Syntheses」) in the voice `voice` names, one of the voices of that
  engine; any other voice is answered 404 `not-found`. `input` is its written and its spoken words at once, said as
  given: nothing converts or reviews it. Its language is the one its words are in, else the voice's. The request is
  its caller's read of it, so a caller that goes ends it on the caller's clock (「The clocks」); a synthesis that
  fails is answered 500 `failed` with its `failure`.
- **`input`** holds something to say in at most 10,000 characters, else 400 `bad-request`.
- **`response_format`** is `opus`, which an absent one means; any other is 400 `unsupported-format`. A field the
  table does not name is 400 `bad-request`.
- **The models** are `fish-s2-pro`, then those the speech server names on its own `GET /v1/models`, asked with no
  card on the first node of the voice node list whose shell answers. Where a speech server is named and no node
  answers, or that node's server does not, the list fails with 500 `failed`.

## Transcriptions

| Route | Body | Answer |
|---|---|---|
| `POST /transcriptions` | `language`, `files` | 201, the transcription |
| `GET /transcriptions/{transcriptionId}` | | one transcription |

- **A transcription:** `id`, `language`, `state`, `text` (null until done) and `createdAt`. Its state is
  `waiting`, `running`, `done` or `failed`.
- **`files` are paths on the engine's own machine,** one or more, in the order their words are answered. A
  language other than `ko` or `en` is answered 400 `bad-request`.
- **The answer is immediate,** state `waiting`; the transcription runs apart and ends `done`, with `text`
  holding one file's words to a line in the order given, or `failed`. The end is published as
  `transcription.ended`.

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
| `gone` | 410 | the events since the number asked for are no longer kept |
| `unknown-emotion` | 422 | the emotion is not one of the engine's policy values |
| `retired-voice` | 422 | the voice belongs to an engine the voice no longer speaks; it is kept and never spoken |
| `unreadable-source` | 422 | an encoding's wav is not a file the engine can read |
| `unconverted-run` | 422 | the spoken words given hold nothing, or hold what the check finds; the sentence names the first word that failed |
| `unknown-model` | 400 | the speech API was asked for a model and no speech server is named to speak it |
| `unsupported-format` | 400 | the speech API was asked for a `response_format` other than `opus` |
| `failed` | 500 | the engine failed; the sentence is the failure |

## The voice servers and the card

- **Each voice node runs `synth/voice-fish.py` on the engine environment** as the user unit
  `bmo-voice-server.service`, listening on the node's loopback and taking a line on the node's own shell
  (`docs/voice-plan.md`, 「The voice nodes」).
- **A voice server takes its turn on the node's card through the card arbiter's own turn client,** installed
  on the node by the arbiter, and holds the card lock while it speaks.
- **The card declaration** is `weights/voice.card.toml`: the service `voice`, standing on every node its placement
  names (`spread` `many`), not alone and at a priority below every service that stands alone on the GPU nodes, so it
  joins the reservation of the node it is placed on (`docs/voice-plan.md`, 「Where they run」), yielding the card by
  its turn, its adapter the node scripts' own. The master reads it from
  this repository's deploy tree (`docs/deploy.md`); no node is named in it.
- **Which node speaks a line is the arbiter's master's to say.** Every synthesis asks the master a demand for
  one card of the service `voice`, naming no node, with the work key `voice:synthesis:<synthesisId>` and a
  reference naming the synthesis and its voice. The line is spoken on the node of the card granted, reached as
  the node service's answer for that node says, and the demand is given back once the line ends, spoken or
  failed. A forwarded line of the speech API asks its card the same way (「The speech API」).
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
- **The wait for the card ends only by its grant,** a refusal of the master's, the caller's clock or a briefing's
  stop (「Syntheses」, 「The clocks」). While the master holds the demand in line, or cannot be reached, the
  synthesis stays `waiting`, its `wait` on `demand` and its `waitingOn` saying why. A master that answers `404` for the demand, one
  restarted, is asked a new one. `voice` placed on no node (`no-place`) and any other refusal of the master's
  fail the synthesis at once, the demand it held given back.
- **A card the node's arbiter keeps from the line:** where the node's server answers that its card arbiter gives the
  voice no place on the card (503), the demand is read again until its card is granted again, and the line is asked of
  that card's node once more, the synthesis `waiting` on its demand meanwhile.
- **Every demand the engine holds stands in its ledger** (`docs/store.md`, 「The folder」) from its asking until
  the master answers its give-back, `204` or `404`, or answers `404` for it by its id; a give-back the master
  refuses leaves it there.
- **The master is the truth at start.** Before any line of the new process asks, every demand the ledger holds
  is given back, and so is every demand the master holds whose work key is `voice:synthesis:<synthesisId>` or
  `voice:speech:<random>`, since no line of the new process holds one yet: what a process left behind, in the ledger or not.
- **A node's answer to a line names the sound's `seconds`;** one that names none fails the synthesis. The node's other
  measurements, the voice's load time, the speaking time, the load's parts and the checkpoint, are carried as absent
  where its answer names none.
- **A node out of reach is never quietly replaced by this machine's card:** the synthesis fails, naming the node
  and what it met.
- **A line on its node is followed by its stage.** The voice server writes where each line it holds stands, beside
  the call's files on the node, each time that changes: behind another line, waiting for its turn on the card,
  waiting for room on the card, loading the voice, each piece spoken. Every look the engine takes at the call reads
  the line's stage and the moment any line of that server last moved; the line's `waitingOn` names the stage, and
  the node's progress clock ends a line whose stage and server both stand still for its span (「The clocks」).
- **A line the engine lets go of is ended on its node:** where a clock or a stop ends it, or it ends any other way,
  the asker started for it on the node is ended with its process group and the call's files are removed, and the
  voice server drops a line whose asker has gone rather than take the card for it.

## What the engine calls

### A speech API

| Call | Route | Used for |
|---|---|---|
| a line's sound | `POST <address>/v1/audio/speech` with `model`, `voice`, `input` and `response_format` `opus` | the whole sound of a line in an `openai-speech` voice, OGG/Opus, `input` being its spoken words, and of a speech the speech server is forwarded (「The speech API」) |
| the models | `GET <address>/v1/models` | the speech server's models, listed after the engine's own |
| the voices | `GET <address>/v1/voices` | the voices installed on a node's speech server, for `GET /voice-servers` |

The address, the model, the voice and the key's file are the voice's own (`docs/voice-plan.md`, 「The voices」), so
any API of this shape serves. The key, where one is named, goes as the bearer. A non-2xx answer fails the line with
the address, the status and the start of the body; the synthesis asks no card for such a line.

The speech server is the one `[speech_server]` names, called on a voice node through that node's shell (「The speech
API」).

### bmo-node

| Call | Route | Used for |
|---|---|---|
| the node list | `GET /nodes` with `after?` | every node by its `name`, in the list's order, a page of `items` read after another while `more` holds: the nodes the training runner looks at where no `--node` names any (`docs/voice-plan.md`, 「Placing a step on a card」) |
| a node's target | `GET /nodes/{name}/target` | how a voice node is reached: `kind`, then an ssh node's `host`, `port`, `user`, `keyPath?`, `shell?` and `sshArgs`, the arguments that open a batch SSH login ahead of the command, or a hub node's `hubAddress`, `hubTokenFile` and `agentName` |

A refusal of the node service is read as its own answer, `answered` false and a `refusal` carrying `code` and
`message`, and carried as the engine's failure.

### bmo-arbiter

The arbiter's master (its `docs/api.md`, 「Demands」).

| Call | Route | Used for |
|---|---|---|
| a demand | `POST /demands` with `serviceName` `voice`, `count` 1, `workKey` and `ref` | a card of `voice` for one synthesis or forwarded speech line: `201` granted, `202` waiting, `422` `no-place` where `voice` is placed on no node |
| the demands read | `GET /demands` | every demand the master holds: read once a second while any line waits, each waiting line's demand as it stands; read for a line's work key where its ask was not answered; and read once as the service starts, for the demands of `voice:synthesis:` and `voice:speech:` work keys an earlier process left |
| a demand read | `GET /demands/{demandId}` | a line's demand as it stands where a read of every demand did not hold it, or once other work held its card from under the line; `404` alone is the master holding it no more |
| the demand given back | `DELETE /demands/{demandId}` | `204`, or `404` where it is given back already |

- **A granted card** is the first of `cards` on a demand `granted` with nothing `taken`; its `nodeName` is the
  node that speaks the line.
- **The master not reached,** an answer of 502 or 503 and an answer that does not arrive are all asked again a
  second later, however often.

### bmo-agency

The co-worker pool and its role's sessions (its `docs/api.md`, 「slots, reservations and places」 and
「sessions」), for the spoken words a synthesis is derived (「How the engine derives the spoken words」).

| Call | Route | Used for |
|---|---|---|
| a slot | `POST /slot-requests` with `owner` `voice:synthesis:<synthesisId>`, `requestKey` `voice:synthesis:<synthesisId>:<drawn>`, a number drawn at random for the ask, `role`, `source` `voice`, `askedBy` where the line names one, and `provider` and `model` where the settings name them | the slot the derivation runs on, with its token, its state and the provider, model and effort it is let in on |
| its admission and its end | `PATCH /slot-requests/{token}` | asked with no state, again and again while its `state` is `waiting` or `reserved`, until it is `active` or its try's span is spent; `released` or `cancelled`, with `endedBy` and `outcome`, ends the asking and a new slot is asked; given back with `finished` and its outcome, `cancel` where no send ran |
| why it is held | `GET /slot-requests/{token}` | read each time its admission is asked while it waits: its `heldFor`, what cannot carry the work on the road it was asked on and when that road reopens, told as the synthesis's `waitingOn` |
| everything a synthesis holds | `DELETE /slot-requests?owner=voice:synthesis:<synthesisId>` | asked as the service starts, for each synthesis an earlier process left unspoken, before it is taken up: its slots given back and the sessions bound to them ended |
| a session | `POST /sessions` with `scope` `role`, `slot` the slot's token, `line`, `systemPrompt`, `labels` naming the synthesis and `toolsAllowed` empty | the derivation's role's session, on the slot's role, provider, model and effort, agency binding the slot to it; `422` `slot-not-active` or `contradicts-slot` and `503` `line-not-carried` give the slot back and a new one is asked |
| its sends | `POST /sessions/{sessionId}/messages` with `prompt`, `resume` `fresh`, `name`, `title`, `chat` 0 (the derivation stands under no room), `hearsWords` false and `variables` empty | one try on the session's road, answered once it ends; its `answer` is the model's, and where it wrote nothing its `outcome` and `reason` say how it ended |
| its end | `DELETE /sessions/{sessionId}` | the session ended once the spoken words stand; one still busy is asked again |

### bmo-gate

The gate's translator (its `docs/api.md`, 「Translations」), for a delivery instruction the voice server reads.

| Call | Route | Used for |
|---|---|---|
| a reading | `POST /translations` with `language` `en` and `originals` the one instruction | the instruction in English, asked as a line is asked of its node where the instruction holds a letter outside the Latin script; an instruction of Latin letters alone is handed over as written with no call |

- **The call is waited on for at most 120 seconds,** since the gate's translator works through a queue.
- **Nothing is refused for its language.** A reading the gate gives whole goes on in English; one it gives only in
  part goes on as the gate gave it, the parts it could not render as written; with no gate named, no answer
  within the ceiling, a refusal or an answer that does not read, the instruction goes on as written. The journal
  says once for each line which of these it was.

### bmo-web

| Call | Route | Used for |
|---|---|---|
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

- **The tool host serves three entries from the voice's own folder** (bmo-pocket's `docs/mcp-host.md`, 「Placed
  tools」): a session the shell guard keeps off every unit's loopback port, the chat agent among them, reads
  through `voice/servers` which voice nodes stand in the voice node list and whether their servers answer, since
  the tool host runs it outside every harness, and makes a sound of any words in any served voice through
  `voice/generate`; and a worker whose role holds `room.send`, the producer among them, writes a finished
  synthesis's sound through `worker/voice_sound`. It is the folder `tools/servers/`, the crate
  `voice-servers-tool`, built into the release and placed before the flip for this service, with the capabilities
  its entries ask for allowed (`docs/deploy.md`).
- **`voice/servers`** asks for `room.tools`, is read-only and takes no arguments. **`voice/generate`** asks for
  `room.tools` and takes `voiceName`, `text`, and optionally `emotion`, `language` and the absolute `path` to
  write. **`worker/voice_sound`** asks for `room.send`, takes a `synthesisId`, the `key` the synthesis was taken
  in under and the absolute `path` to write, and answers the path with the bytes written. Each entry names a
  manual placed beside the manifest (`servers.md`, `generate.md`, `voice_sound.md`): its arguments, its answer and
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
| `listen <file>…` | asks `POST /transcriptions` for the files in `--language` and waits for it to end, however long it takes; prints what was heard, or the transcription as JSON with `--json` |
| `brief` | asks `POST /briefings` for a line spoken in `--voice` for the room `--chat`, of kind `--kind` (`summary`, `full` or `speech`), with `--text`, and optional `--spoken`, `--title`, `--emotion`, `--message` and `--plays`; waits for the engine to speak it, however long it takes, then prints its id, or the briefing as JSON with `--json`; one that ends `failed` ends 1 naming the briefing twice over and the engine's sentence for why it was never voiced, and one that ends `stopped` says it was stopped |
| `brief-attach <document> <file> [voice]` | speaks the text the file holds as a document's narration and attaches its sound to that document of the archive for the account or unit the calling program acts for, waiting at most `--within` minutes for the synthesis (「Narrating a document」) |
| `health` | asks the service the settings name for `GET /health`, with its token, and exits 0 where it answers ready, 1 where it answers otherwise or nothing listens; it waits for the answer however long it takes |
| `mcp` | runs the harness plugin's MCP server; `--address` and `--token` name the engine |
| `openapi` | prints `docs/openapi.json` as the repository keeps it |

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
asked to speak with; `engines`, the engines a served voice may belong to (`fish-s2-pro` and `openai-speech`);
`token_prefix`, what every token the voice makes as a credential opens with (`sk-bmo-`, 「Tokens」); and `clocks`, the
spans of the five clocks that end a synthesis (「Syntheses」, 「The clocks」): `caller_gone_seconds`,
`node_answer_seconds`, `node_still_seconds`, `speech_answer_seconds`, and the spoken words' `spoken_first_wait_seconds`, `spoken_longest_wait_seconds`,
`spoken_tries` and `spoken_same_cause_tries`. No route serves them; the voices list the emotions, and a synthesis
outside them is refused.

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
| `[units.arbiter]` | `address` and `token_file?` of the arbiter's master, which grants every synthesis its card |
| `[units.web]` | `address` and `token_file?` of the account service the script studio signs in against |
| `[units.agency]` | optional, `address` and `token_file?` of agency, whose co-worker pool reviews what the mechanical conversion left; a line with a word left for the review waits, its `waitingOn` saying so, while none is named, and a line the conversion settles needs no agency at all |
| `[units.gate]` | optional, `address` and `token_file?` of the gate, whose translator puts a delivery instruction into English (「bmo-gate」); one in another script goes as written while none is named |
| `[speech_server]` | optional, the speech server on every voice node, which the speech API forwards every model but its own to: `address`, its base address on each node's loopback (「The speech API」) |
| `[units.artifact]` | optional, `address` and `token_file?` of the archive a narration is attached to; `brief-attach` is refused while none is named |
| `[narration]` | optional, `voice`, the voice `brief-attach` speaks in where its caller names none |
| `[spoken]` | optional, how the spoken words are derived: `role`, the agency role the slot is asked for (`transliterator`), `line`, the runner line its session goes out on (`search`), and `provider?` and `model?`, the road the slot is asked on, named together or not at all, the role's order picking where they are not |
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
