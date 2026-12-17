# The voice

How a text becomes sound: the synthesiser, the road it takes to the voice nodes or to a speech API, how a written
line is made a script for speaking, the trained voices and their table, where the voices are trained, and the voice servers on
the voice nodes. What a caller does with the sound is the caller's.

## The synthesiser

- **Fish Audio S2-Pro is the one synthesiser the voice nodes run.** A voice of it is a LoRA fine-tune of S2-Pro's
  slow autoregressive model on an agent's own recorded lines (「The voices」), at 48 kHz, with no reference clip: the
  voice is carried by the adapter alone. A voice of a speech API is spoken by that API's own model (「Which road
  speaks a line」).
- **Where a line's voice cannot speak it, nothing is said.** There is no other synthesiser to fall back on.
- **VoxCPM2 is retired.** Its voices stay under the voices folder as data, known as its by holding no `voice.toml`
  (「The voices」), and none of them is served: a synthesis or a briefing naming one is refused 422 `retired-voice`
  (`docs/boundary-api.md`, 「Errors」). The engine a voice must name to be spoken is one of the policy's `engines`
  (`policy/voice.toml`): `fish-s2-pro` or `openai-speech`.
- **What it costs:** the server's process peaks at about 11,100 MiB while it speaks a line, and up to 11,800 MiB for a
  piece of about a thousand frames, about 10.3 GiB of it resident once the model is loaded, so a voice node lends a 12 GB card whole for as long as the model is up; a smaller card
  does not take it. On an RTX 4070 it makes about 25 frames a second, a little faster than real time: about 1.1
  seconds of sound for every second of speaking, once the frame step is compiled (「How the model is loaded」).
- **What fits it in 12 GB** is the mouth's own way of loading the model (「How the model is loaded」).
- **The licence:** S2-Pro's weights, and every adapter trained on them, are under the Fish Audio Research
  License: research and non-commercial use only. A voice spoken for a paying service needs Fish Audio's own
  agreement first.

## The environments

- **Two interpreters, outside the repository,** each under `bmo-voice/` in the account's home:
  - **the voice environment,** `bmo-voice/.venv` on the operations machine: the OGG/Opus encoder every road ends
    in, and Whisper, for the transcriber and for measuring a voice. Its package list is
    `synth/voice-node-requirements.txt`, a full freeze, installed there as it stands without resolving dependencies,
    the CUDA build of torch from its own index;
  - **the engine environment,** `bmo-voice/fish-speech/` on each voice node: a checkout of Fish Audio's
    `fish-speech` at the commit `synth/engine.toml` pins, and its virtual environment `.venv` inside it, built by
    uv from the checkout's own lockfile with the CUDA 12.9 extra, the microphone package left out since nothing
    here records, and the machine's certificate store trusted for the downloads. The checkout is used as it
    stands: what the voice needs of the model beyond it is the mouth's own code (「How the model is loaded」).
- **`BMO_VOICE_PYTHON` and `BMO_ASR_PYTHON`** name the encoder's and the recogniser's interpreter, and
  **`BMO_VOX_PYTHON`** the mouth's, for a process that runs the tool entry itself, a run by hand or a test; a call
  through the tool host carries none of its caller's variables, and each runs on its environment under the call's
  home.
- **No interpreter at all** is a failure.

## Which road speaks a line

- **Every line is spoken in a voice,** one row of the voices table, named by the synthesis itself. The engine its
  folder's `voice.toml` names picks the road, never the voice's name.
- **An `openai-speech` voice is spoken by a speech API:** the engine asks `POST /v1/audio/speech` of the API its
  `[speech]` table names, for its model and voice, with the line's spoken words and `response_format` `opus`, and
  keeps the OGG/Opus sound answered as it stands. The synthesis asks no card and reaches no node; the style, the
  seed and the emotion are not sent. An API that refuses, answers no OGG/Opus sound or does not answer within the speech
  answer's clock fails the synthesis, naming its address, and a stopped line's call is closed.
- **The engine is a speech API itself** (`docs/boundary-api.md`, 「The speech API」): its `fish-s2-pro` model speaks
  on the road below, and every other model is forwarded to the speech server on the voice node of a card the master
  grants the line. That server resolves a voice in its own list alone, never in the engine's table, so no call comes
  back round.
- **A `fish-s2-pro` voice is spoken on a voice node,** and where is the arbiter's master's to say (「Which node
  speaks a line」):
  - `voice` placed on a voice node: spoken on the voice server of the node the master grants the synthesis a card
    of `voice` on, and encoded on the operations machine by the `voice/encoder` entry;
  - `voice` placed on no node: the synthesis fails. The engine keeps no fallback onto the operations machine's
    card.
- **A voice the table does not hold, a node out of reach and a voice server that does not answer** leave the
  synthesis `failed`; nothing is spoken and the failure is the member's state.
- **A session kept off the engine's port, the chat agent among them,** reads which nodes are listed and whether
  their speech servers answer through the hosted tool `voice/servers` (`docs/boundary-api.md`, 「The hosted tool」).
- **`synth/voice-fish.py`** is the trained voice's mouth, both on a card of the machine it runs on and as the voice
  server.
- **`synth/voice-encode.py`** is the encoder: it loads no model, takes a wav a mouth spoke and writes it as
  OGG/Opus, with nothing laid over the voice.
- **No formatting gate:** sound has no markup. The line is made a script for speaking instead (「A line is spoken
  as a script」).

## One at a time on the operations machine's card

- **A line spoken there loads a model per call:** no daemon holds one, so each line pays the load.
- **Callers queue** in front of one lock file, `voice/locks/voice-synth.lock`, so only one goes onto the card at a
  time. The lock stands in the `voice/mouth` entry, in front of the synthesiser and nowhere else, so no caller
  reaches the card without it.
- **A caller's stop reaches the synthesiser:** a caller that stops a call closes it, and the call's process group
  ends, the synthesiser and its hold on the lock with it.
- **A voice server queues for itself:** a line sent to it takes no lock here, and the server speaks one line at a
  time behind a lock of its own.

## The voice as a tool

- **`synth/tool.toml` declares the voice's entries,** four of the `voice` namespace, each for the system alone:
  never shown to a session, called through the tool host's control socket.
  - **`voice/mouth`** speaks one line on this machine's card, where the engine environment stands: the words or a
    file holding them, where the sound goes and where its wav is kept where asked, and the voice row's checkpoint,
    seed, delivery and sentence switch. It stands in the card's line itself, waiting for the lock
    however long the lines ahead of it take.
  - **`voice/encoder`** writes a wav as OGG/Opus, in no line, since the card is not touched.
  - **`voice/transcriber`** takes spoken files down in one language, each answered with what was heard, in the
    order given, on the card where it is free and on the processor otherwise (「Where a transcription runs」).
- **Its executable is `synth/voice-tool.py`,** on the system's `python3` and the standard library alone, placed
  with the mouth, the encoder and the transcriber it runs and the tool host's Python helper; each file it runs runs
  on the voice environment's interpreter.
- **No clock bounds a call:** the manifest declares no span and the tool host keeps none, so a call ends when its
  work ends, fails, or its caller stops it.

## Where a transcription runs

- **On the operations machine's card only while the card is free,** and on its processor otherwise. The
  transcriber tries the card lock (「How it holds the card」) once, without waiting: where it gets it, Whisper runs
  on the card in half precision and the lock is held until the last file is heard and the model is off the card;
  where another occupant holds it, a model resting there or a claim, Whisper runs on the processor in full
  precision. A machine with no CUDA runs it on the processor.
- **It asks the card arbiter for no turn.** A transcription is short work the processor carries as well, so it
  never makes a model resting on the card give way for it and never waits in the card's line behind other work.
  While it holds the lock it is the card's one occupant as the arbiter's rules require, and a claim that comes
  meanwhile waits for it to end.
- **A card that runs out of memory hands the work to the processor:** where loading the model or hearing a file
  fails for want of the card's memory, the model is let go off the card, the allocator's cache emptied and the lock
  given back, and that file and every one after it are heard on the processor. The files are answered in the order
  given either way.

## Encoding

- **A voice message is OGG/Opus.** libsndfile writes it directly, so the mouth writes that format with
  `soundfile`, and neither it nor a voice node needs ffmpeg or sox.

## A line is spoken as a script

- **A line written for a room is markdown, and a voice reads its marks.** The engine makes the line a script for
  speaking first, mechanically; no model rewrites its words here.
  - A list item whose head is a bold title, or a title closed by a colon, is joined to what follows it as one
    sentence, the title taking its topic particle by its last syllable.
  - An item's other lines are joined to it with a space, so one item is one sentence.
  - A numbered item opens with its ordinal said as a word, as the language's reading table gives it, and a comma.
  - A paragraph opening with a line wholly in bold is joined to the lines under it the same way.
  - A table row is its cells joined by commas, its separator row dropped.
  - Bullets, heading marks, quote marks, rules, bold, italics, strike-through and link targets are dropped and their
    words kept; a picture is its description.
  - A fenced code block is not spoken at all; inline code is kept as code.
- **A web address is said to be attached,** never read out:
  - an address is found by the web address rule of bmo-text: it runs to the next space or Korean letter, and the
    punctuation after it and a closing bracket it did not open are the sentence's;
  - a bare address, one in angle brackets and inline code holding only an address are taken out; a link's words
    are said and its address is not; an address in brackets goes with its brackets;
  - an address a Korean particle or word is written onto is said as the reading table's word for an address, the
    particle fitted to it;
  - a colon left at the end of a line by the address after it is dropped, and a line left with no words is not
    said;
  - one sentence closes the script, however many addresses were taken out, in the line's language and politeness,
    as the reading table words it.
- **The particle after a title** is settled last, once the title's reading stands.
- **The script is a briefing's written words and what `POST /script-readings` answers,** and it is the words the
  mechanical conversion works on. The synthesiser is handed a line's spoken words, never the script itself
  (`docs/boundary-api.md`, 「The spoken words」).

### Which language a line is said in

- **A line is said in one language, whole,** and its spoken words are made and checked in it
  (`docs/boundary-api.md`, 「The spoken words」). The mouth speaks a line whole; S2-Pro reads both languages.
- **A caller that names the language decides it.** Where none is named, the line's written words do, a briefing's
  script or a synthesis's text: each word between spaces that holds a Hangul letter is a Korean word, and each
  other word holding a Latin letter an English one.
- **More English words than Korean make an English line,** spoken as English: its spoken words are English words,
  with no Korean reading of them. As many Korean words or more make a Korean line, so a Korean sentence carrying
  English names, terms or code stays Korean, its particles written onto them counting each such word as Korean.
- **A line holding neither,** figures alone or another script, is said in its voice's own language.

## How names are said

- **One table says it for both languages:** `voice_names` (`docs/store.md`), one row per spelling, each with what a
  Korean line and an English line say in its place. An empty reading leaves the spelling as written.
- **Its rows are the agreed readings every line's spoken words are made with** (`docs/boundary-api.md`, 「The spoken
  words」): the mechanical conversion puts a row into a line wherever the line's own words hold its spelling and the
  row says the whole word (`「The mechanical conversion」`), and what it leaves is read by the review with its own
  judgement (`docs/boundary-api.md`, 「How the engine derives the spoken words」). A spelling is held where nothing
  that is a letter or a figure stands before it and no roman letter or figure follows it, so a Korean particle may be
  written onto one; matches are made without regard to case, as the table is keyed, and where two stand at one place
  the longer is taken. A row the line holds no spelling of stands out of the line, and a row whose reading the check
  refuses for its own spelling, a figure in it not said as written, is put into no line.
- **A reading the review answered for a word nothing held is written in as a row,** for the spelling the word is
  written with, so the same name is read the same way next time, by the conversion and with no model asked. What the
  review mends for one line's context, a settled reading the line makes wrong, writes no row: it stands with that
  line's record alone, where a row mended again and again shows itself and waits for its owner. A row is never keyed to
  a word of one character, to an address, a path or code, or to an identifier, a commit hash or a digest.
- **A row is the owner's to correct,** and a correction wins from then on: `scripts/voice-names.ts` lists the table,
  `--set <spelling> <korean> <english>` writes a row, `--remove <spelling>` takes one off. A Korean reading carries
  no roman letter and an English one no Hangul.
- **A table first made is given the seed names** of `data/ko/voice-names.toml`; a table that stands is left as it is.
  The names a deployment's own agents, units and owner go by are its own rows.

## How figures are said

- **These rules say a word of figures whole, or not at all.** The mechanical conversion puts what they say into a
  line's words where they settle one reading (`「The mechanical conversion」`); a word they cannot say whole is left
  for the review, and never half-said. The check holds a line's spoken words to these rules, so a word they settled
  that its spoken words do not say is refused (`docs/boundary-api.md`, 「The spoken words」). The rules are the
  reading table's, kept with it.
- **The check reads the figures with the same words.** Every number of the written words is looked for in the
  spoken words in each reading the language's words give it: Sino-Korean; figure by figure, zero said either way,
  or as a name's figures are said in English; native, as a count alone; an hour on a twelve-hour clock; a decimal
  with its point said plain or tensed and carried. A number before a counter that asks a reading of its own is
  looked for in that reading alone: a native count, an hour, a month by its own word. Spoken words that say it in
  none are refused, naming the reading these rules give it where it stands. An English line's numbers are read the
  same way in English words.
- **A figure's reading the model writes wrongly is settled the way a name's is:** a row of `voice_names` holds the
  spelling and its Korean reading, and every derivation applies it as it stands (`docs/store.md`). The months and
  days of a date are seeded there, so a month and its counter are read as one word every time.
- **What it reads:** a figure with the marks it is written with (`#`, a thousands comma, a decimal point, a colon, a
  slash, a tilde, `%`, a currency sign), not a figure in or only spaces away from a run holding a roman letter
  unless a counter follows it, and not a figure inside code.
- **How each is said** is the reading table's (`data/ko/voice-script.yaml`): whole numbers in Sino-Korean grouped by
  ten-thousands; an item number with its counter; a count before a native counter in native Korean up to 99; a
  month by its own words; a decimal as its whole part and its figures one by one, three parts or more as a version;
  a fraction; a date year first; an hour native from 1 to 12 and Sino-Korean otherwise; a clock time; a ratio; a
  range; percent, degrees, currency and a leading minus. A counter is a word of its own, and the particle after a
  figure follows its reading.
- **What is said in one breath is written as one word,** because a voice pauses at every space. A figure with its
  counter or its unit is one run, the counter written onto it with no space before it (`여섯건`, `육십일퍼센트`,
  `오천원`). A decimal and a version of two or three parts is one run, its point tensed and the final consonant of
  the tensed point carried onto the figure after it (`구십구쩌모`). Letter names of a run that is no word run
  together the same way, a final consonant carried onto the name after it (`브이에레렘`).
- **A number too long for one breath is broken,** and broken in one place only: a whole number of four digits or
  more stands as two runs with one space between them, its hundreds with what stands before them and its tens and
  ones after, the counter or unit written onto the last of them (`사천사백 이십구번`, `만이천삼백 사십오개`). A
  number of one group of four or fewer digits is one run. The parts of a date and of a clock time are each a run of
  their own with a space between them, as the reading table's templates write them, and are broken no further.
- **Every mark a figure is written with is said or left out, and never echoed.** A mark the reading table gives a
  word for is said in that word; a mark it gives none for makes the whole run one the rules cannot say, and the run
  is then left as written rather than said with the mark standing in it. `#` before a number is a mark with a
  reading of its own, as `%` is: its counter word is said once, and where the line already writes that counter
  after the number, or the word before it makes a second one wrong, it is not said twice. Nothing else is added by
  the mark.
- **The letter names a run that is no word is said by are the reading table's** (`data/ko/voice-script.yaml`), one
  for each roman letter; a figure in such a run is said by its own word. The table also shows the model the runs it
  is to write as they sound.
- **An identifier that is no word is said by its first four characters alone** — a run of hexadecimal characters as
  long as an abbreviated commit hash and holding a figure, which names one commit or one digest. The four are said
  as one run, each by its letter name or its figure word, and the rest of the run is left out; the word beside it
  that says what it is stays. In an English line an identifier is left for the review, as its figures are.
- **Where several readings are right the rules say none of them.** A figure with nothing about it to decide its
  reading — one or two digits with no counter, no unit and no mark that gives one — may be a native count, an hour
  or a number read whole, and is left rather than guessed. A figure of three digits or more, or one a counter, a
  unit, a point, a colon, a slash, a tilde, a sign, a thousands comma or `#` decides, has one reading. A figure
  written onto a name, or only spaces away from a run of roman letters, belongs to that name and is the review's.

## The mechanical conversion

- **What it takes and what it gives back:** the written words of a line, the language it is said in and the rows of
  `voice_names`. It gives the converted line, every word it changed with the words it put in and the rule that said
  them, and every word it left with the reason it left it. Code does all of it; no model is asked, and nothing here
  speaks a line.
- **It is the middle of the three stages a line goes through on its way to a voice:** the words as they were
  written, this conversion, and a review of what the conversion could not say (`docs/boundary-api.md`, 「The spoken
  words」). Every road a line is spoken on runs it before a word of the line reaches a model: a synthesis's and a
  briefing's, each on the words it takes in, a line an earlier process left, on the words its row keeps, and a
  caller's own `spoken`, which is held to the check against what the conversion made of its written words. The rows it
  reads are the whole table, read once for the line, and what it gave stands with the row
  (`docs/store.md`, `voice_syntheses`).
- **A row is put in only where it says a whole word.** A word is what stands of the line between two spaces, and every
  pair of them one spelling runs across, since a row is keyed to a spelling that may itself hold a space. The
  spelling must fill the word, matched without regard to case as the table is keyed, the longer spelling winning where
  two stand at one place; the sentence's own punctuation at either end is not the word's to say, and the line's own
  letters written onto the word stand on as written, a particle among them. Where a row says only part of a word
  nothing is put in there and the word is left: the conversion never writes a reading into half a word, and never
  leaves a mark of the word it broke standing between the parts of what it said.
- **A reading is put in as the row writes it,** spaces and all, so a name the table says in two runs is said in two
  runs with the pause where the row has it. The owner's row is the first word (`scripts/voice-names.ts`), and a row
  whose reading the check refuses for its own spelling is no reading to put in.
- **The particle after a name follows the reading put in,** not the spelling it replaced: the form that fits the
  reading's last syllable stands in place of the one the line wrote, of each pair the reading table gives
  (`data/ko/voice-script.yaml`). It is a change of its own, told by its own rule.
- **A word of figures the engine's rules settle is said by them,** in the runs one breath asks, and an identifier
  that is no word is said by its first four characters (`「How figures are said」`). What they do not settle they leave
  as written: a figure with nothing about it to decide its reading is one of several readings that are all right,
  and a figure written onto a name belongs to that name. In an English line the table's English readings are put in
  and its figures are left for the review, which reads them in English.
- **Where more than one reading is right, the word is left and none is guessed.** Two rows keyed to one spelling with
  different readings give more than one reading at that place, and the conversion takes neither: which is right is
  the line's to say, and a row is read the same way in every line.
- **Every word it leaves stays in the converted line exactly as the line wrote it,** once, and is named once in the
  list of what was left. Nothing is copied, nothing is said twice, and nothing left is answered with a part of itself.
- **What it leaves, and why,** is one of: no row of the table and no rule here says how the word is read; the row
  that holds it says nothing in the language the line is said in; the row's own reading is one the check refuses;
  more than one reading is right; a row says only part of the word; or the word holds a mark nothing here says how to
  read, which is one of an address, a path, code or markup written with, one written between the parts of a word
  where a voice would pause, or the script's own mark of code, since code is said for what it names and never letter
  by letter. The reason is what the review is asked about, so a word the code settled is never opened again.
- **A line the conversion left nothing in needs no review at all:** where its words pass the check they are the
  line's spoken words, no model is asked, and no slot of the pool is held for the line
  (`docs/boundary-api.md`, 「How the engine derives the spoken words」). A line it changed nothing in and left nothing
  in reaches its voice saying its written words as they stand. A line whose converted words do not pass the check, or
  run past the length a line is spoken within, goes to the review as any other does.

## The voices

- **A speech API's voice is a declaration.** Its folder under the voices folder holds `voice.toml` alone, with
  `engine = "openai-speech"` and a `[speech]` table: `address`, the API's base address, `model` and `voice`, as the
  API knows them, and `key_file?`, the file under the data root's `env/` whose key is sent as the bearer.
- **A trained voice is a LoRA fine-tune of S2-Pro** on an agent's recorded lines: an adapter on each attention and
  feed-forward linear of the slow autoregressive model, the fast one and the codec left as they are. Its folder
  under the voices folder holds:
  - **`voice.toml`,** which says what the voice is: its engine, the run and step its adapter was trained at, the
    words of each delivery clip it has, and the temperature and top-p every line of it is sampled with;
  - **`lora.pt`,** the adapter: its two matrices for each linear it names, and the scale they are added at;
  - **`reference.wav`,** where the voice has one: its delivery clip in its own language, takes of its own or the
    recorded speech it was trained on;
  - **`reference.<language>.wav`,** where the voice has one: its delivery clip for lines of another language, a
    take of its own in that language, `reference.en.wav` for English.
- **The adapter carries the voice, and a delivery clip carries how it speaks.** The adapter alone gives the
  timbre; the pitch, pace and mood of a line asked bare are whatever the model draws for that text, so two lines
  differ. A voice whose folder holds `reference.wav`, with the words it says as `reference_words` in its
  `voice.toml`, has every piece of every line asked with that clip in the place S2-Pro reads a reference from, so
  every line and every piece of it is spoken the way the clip is. The clip is whole sentences that end on the
  voice's own fall, since the model ends a piece the way its reference ends: a take of the voice's own asked bare,
  or lines of the recorded speech its adapter was trained on, cut at the quiet after them. A server reads a clip's codes once and keeps them on the host through
  every load after; a clip it could not read is read again by the next line, and the line is spoken without it. A voice with no clip speaks its first piece bare. The row holds no
  reference either way.
- **A line is spoken on the clip of its language.** A voice's clip carries its language's accent into every line
  spoken on it, so a line in another language than the voice's own is spoken on that language's clip,
  `reference.<language>.wav` with its words as `reference_words_<language>`, where the folder holds both, and on
  the voice's own clip otherwise. A Korean line is spoken on the Korean clip, an English line on the English one.
- **A language's clip is chosen by measurement and swapped by hand:** the candidates are takes of one delivery
  sentence in that language drawn bare on several seeds and, where the voice was trained on recorded speech in that
  language, a few of its recorded lines joined; each is measured with `synth/voice-cer.py` in that language, on the
  candidate itself and on lines spoken on it, and the one heard most exactly, most surely in that language, ending on
  the deepest fall and, where the voice copies a speaker, speaking most like that speaker is placed as the clip, its
  words written beside it. Another is put in its place the same way, the file and its words replaced together, and
  the next push brings it to the nodes (「How a voice is measured」).
- **The voices table says which one speaks** (`docs/store.md`): one row per voice, at most one current. The current
  voice is the chat agent's where its registration names none.
- **The instruction is the row's to change:** `scripts/voice-install.ts --style <name> '<words>'`. The mouth puts it
  in brackets before the words, where S2-Pro reads a tag it is given; it is never spoken aloud. It reaches the server
  in English, put into English through the gate where it is written in another script (`docs/boundary-api.md`,
  「bmo-gate」).
- **The seed is the row's too:** `--seed <name> <n>`. A seed names one delivery of one line; every piece of the line
  is spoken on it, so the same line, seed and settings give back the same take every time on one server; a
  server compiled apart may give another (「How the model is loaded」).
- **Whether a line is spoken a sentence at a time is the row's too:** `--sentences <name> on|off`. On, the line is
  cut at its sentences, each spoken on the row's seed with 0.3 seconds of silence between two; off, in passes of
  whole sentences. Either way a sentence too long for one piece is cut at its clauses (「What a long line takes of
  the card」).
- **How a piece ends and meets the next.** A piece is what one call to the model speaks. It ends where the model
  closes its turn, is levelled to the line's loudness (「What the sound carries」), and both its edges are faded over
  10 ms on a raised-cosine curve.
- **A line is one voice from its first piece to its last.** Every piece after the first is spoken on from the line's
  first piece (「What a long line takes of the card」), so the timbre, pitch and pace the first piece took carry through
  the line rather than being drawn afresh at every sentence.
- **No served voice takes a continuation prompt.** `--prompt` and `--prompt-en` are refused; the prompt columns
  stand only on the retired VoxCPM2 rows.
- **A voice joins by name:** `--add <name> --checkpoint <dir>` copies its folder's `voice.toml`, and a trained
  voice's `lora.pt`, under the voices folder and adds a row, the current one where the table held none and not
  current otherwise. A folder whose `voice.toml` names an engine the policy does not is refused, as is a speech
  API's whose `[speech]` table names no `address`, `model` or `voice`. Listed with no flag,
  the script shows every voice, marks the current one and says which are retired. **Switching is one command:**
  `--use <name>` makes that row the one current, and a retired row is refused.

### How the model is loaded

- **On the first line,** not at start, and again on the first after the server gave way (「How it holds the card」),
  from the base weights on the node (「Where the weights live」), in bf16.
- **The adapter is folded into the weights on the host,** before anything goes on the card: each linear it names
  gets its two matrices' product at the adapter's scale added to its weight, in fp32, written back in bf16. A line
  in another voice loads the base again.
- **The context is 3,072 tokens:** 2,048 of them are what one piece may generate, about 95 seconds of sound, and
  the 1,024 left take its prompt, which with no reference clip is the text and a few markers.
- **The codec's attention masks are made at each of its transformers' own block length,** not the 32,768 its code
  builds them at, which would take 4 GiB of the card for lengths no piece reaches.
- **The codec is cast to bf16 on the host and put on the card once,** so the card never holds a float32 copy beside
  it.
- **The card's memory is mapped in segments that grow and shrink** (PyTorch's expandable segments), set by the mouth
  before torch is first imported: what one pass frees is used again whole by the next rather than left in pieces
  too small for it. A line peaks about 450 MiB lower than in fixed blocks, and a piece of about a thousand frames
  still has its codec pass on the card.
- **The frame step is compiled and replayed as one CUDA graph.** What makes one frame of a piece once its prompt is
  read, the slow model's token and the fast model's ten codebooks with the sampling among them, is fish-speech's own
  decode step, compiled by inductor at its fixed shapes the first time a piece is spoken after a start, then
  captured as one CUDA graph and replayed frame after frame. The prompt's own pass is not compiled: its length is
  the piece's.
  - **Its shapes never change:** its attention reads the whole context, masked to what the piece has written.
  - **Each kernel runs in the fastest configuration the node measured for it,** the measurements kept beside the
    compiled kernels. Kernels measured apart do their arithmetic in another order, so a seed may give another take
    of a line on another node or after a start: the voice and its intelligibility are the same, measured against
    the step uncompiled (an ECAPA likeness of 0.94 to 0.98 and a character error rate within the uncompiled draws),
    the take is not.
  - **What it buys,** measured on a 4070 against the same step uncompiled: about 25 frames a second against 12.2, a
    1,664-character line in 181 seconds against 352.
  - **What it costs:** compiling takes two to three minutes the first time on a node and about half a minute
    after that, which reads the compiled kernels back from `bmo-voice/compiled/` on the node's home disk (the
    unit's `TORCHINDUCTOR_CACHE_DIR`). The first line after a start pays it. A load after the server gave way, or for
    another voice, does not (「The model's frame stays」 below). The graph takes about 50 MiB of the card beside the
    model.
  - **The graph reads the weights and the key-value caches where they stood when it was captured,** so it is let go
    before either is let go, before a long piece's codec pass and as the model is let go, and captured again by the
    next frame, in under a second. What was compiled stays across the lines of every thread for as long as the
    server's process does.
  - **The model's frame stays when its weights go.** Giving the card away empties every tensor the model holds and
    lets the codec go, and keeps the model's own modules, which then hold no weight, with the step compiled for
    them. The next load reads the weights as any load does and puts them into those same modules, so the compiled
    step still stands for them and only the graph is captured again: a load after giving way costs the weights and
    under a second more, where compiling again cost about thirteen seconds a line. The frame holds nothing on the
    card and next to nothing on the host.
  - **A server whose step is compiled again all the same goes back to letting everything go.** Where the first
    capture after such a load takes more than five seconds, the step was compiled again, so keeping the frame bought
    nothing: from then on that process lets the frame and what was compiled go with the weights, as a load that
    could not put its weights into the kept frame does at once, and as a first line on a kept frame that fails
    does, said once in the server's log.
  - **A frame step that fails to compile is taken uncompiled** for the rest of the process, said once in the
    journal, its attention on the card's fused kernels rather than the plain one fish-speech's generator asks for,
    which uncompiled is about 3% faster.

## Where the weights live

- **The voices stand under the data root's `voice/voices/`** (`weights/checkpoints.toml`), never in an experiment's
  directory, which another job may prune; the data root is outside every checkout and carried by the deployment's
  backup. Only what speaking needs is copied: a voice's `voice.toml` and `lora.pt`. The retired VoxCPM2 voices keep
  what they were installed with.
- **The base weights** are `fishaudio/s2-pro` at the revision `synth/engine.toml` pins, each of its files there with
  its size and SHA-256: the model's two shards and their index, the codec, the configuration and the tokenizer's
  files. The operations machine holds them in its Hugging Face cache, as that revision's snapshot; the repository is
  gated, so the snapshot is fetched there once with the owner's own Hugging Face sign-in, or copied from a machine
  that holds it.
- **On a voice node** they stand under `bmo-voice/s2-pro/` in the account's home, on the disk the home is on and
  never another; `setup` carries each file only where the node's copy is missing or its digest differs, and checks
  every copy it made by its digest.

## Where the voice is trained

- **On the nodes an experiment's pipeline names,** in the environment the experiment brings with it. An experiment stands on its home, the node named with `--home`,
  under `bmo-voice-train/` in the account's home: the training code a run imports and `experiments/<run>/`.
- **The copy under the script studio's data root is the record,** `experiments/<run>/` there, and the one place an
  experiment's scripts are written; what a run executes is carried out to the node it runs on.

### Placing a step on a card

- **`scripts/voice-train.ts` runs one step of an experiment on a card and brings its results home.** It works
  from the operations machine, where every node is reached.
  - `nodes` says, for every node the node service lists or each one `--node` names, whether it carries the voice
    environment and a card arbiter, what stands on its card, and whether the card is its own or shared with the
    voice server.
  - `run --experiment <name> --step <label> --node <name>… --home <name> [--carry <path>]… [--bring <path>]… --
    <command…>` does one step from start to end on one of the nodes it names.
- **A card is the node's card arbiter's to tell about and to hand over** (bmo-arbiter's `docs/api.md`, 「The
  card」, `docs/node-arbiter.md`, 「The hold」): its card read on the node's loopback names the card as the driver
  sees it, the pids holding the card lock, the claim standing and the tickets in line. A node whose arbiter does
  not answer, or names no card the driver sees, takes no step.
- **A node takes a step while no other training step runs there,** whoever else holds, claims or waits for its
  card: the step asks the arbiter for its turn and waits in the node's queue, and what stands on the card is the
  arbiter's to move. A step waits, asking once a minute, only while every node it may use runs a training step.
- **An idle card is chosen before a busy one, and among either a card of its own before the voice server's.** A card
  is idle when the arbiter names no claim on it, nobody but the voice server holds its lock, and nobody is in line
  for it but to rest. Choosing a card is done by one runner at a time, under `voice/locks/voice-train.lock`, so steps
  launched together never pick the same card. The step is told in `BMO_VOICE_CARD`: `own` or `shared`.
- **The step takes its turn on the card through the arbiter's turn client** (「The turn client」), as the voice, at
  the services' tier the arbiter's covenant gives training (bmo-arbiter's `docs/node-arbiter.md`, 「Priority and
  yielding」). It waits for the turn, holds the card lock from its start to its end without giving way, and lets go
  as it ends. What stands on the card when it asks gives way as the arbiter's rules say: a voice server resting
  there, as it gives way to any occupant that asks; a server of the same tier that yields by its process, such as an
  image engine, stopped by the card master while no demand stands on it and started again once the step has ended
  (bmo-arbiter's `docs/placement.md`, 「Yielding by the process」); one in the middle of a request, once that
  request ends; and a claim, once it ends.
- **What the step needs is carried before it starts:** the experiment's folder but for what its runs write, and every
  path `--carry` names, wherever the node lacks a file or holds a different one; then the record's top-level files.
- **The step runs apart,** as the transient user unit `bmo-voice-train-<experiment>-<step>`, its output in
  `steps/<step>.log` and its exit in `steps/<step>.code`; what `--bring` names comes back once it ends, and every step
  leaves a line in the record's `steps.log`. The runner looks at the step every half minute until it has an exit or
  its unit has gone; a node that does not answer a look is looked at again, however long it stays out of reach.

## The voice nodes

### Where they run

- **On every node of the voice node list,** `voice_nodes` (`docs/store.md`), as the user unit
  `bmo-voice-server.service` with the same voices directory, so any of them speaks a line exactly as another would.
  Lingering is on for the account, so the unit starts with the machine. The unit is named apart from the service's
  own `bmo-voice.service`, so the operations machine may be a voice node as well. A stop of the unit waits for the
  server to end, which it does on the signal itself, and never kills it after a span.
- **`voice` stands on as many nodes as its placement names:** its declaration, `weights/voice.card.toml`, spreads it
  over several (`spread` `many`). It does not stand alone, and its priority, 40, is below every service that does on
  the lab's GPU nodes, so it joins the reservation of whatever node it is placed on, named there after the services
  that reserve it, and shares the card with them by its tier (「Which node speaks a line」). The nodes themselves are
  named only in the arbiter's placement, never here.
- **The list is the card arbiter's to change,** through the voice's adapter: `bmo-arbiter place voice --to <node>`
  and `bmo-arbiter remove voice --from <node>`. A node taken off keeps its server; putting it back is all it takes to
  speak there again. An empty list places `voice` nowhere, and a synthesis fails.
- **A node whose reservation does not name `voice` is never a voice node:** named on the list all the same, it is
  out of reach.
- **Port 7432 on each node's loopback, and nowhere else.** Every call reaches it through the node's own shell, `ssh`
  for an ssh node and the hub's exec and file transfer for a hub node, as the node service's target gives it.
- **What a node takes:** a card of 12 GB or more (「The synthesiser」); a smaller card cannot be a voice node.
- **What lands on each node,** under `bmo-voice/` in the account's home: the server file, the engine environment
  (`fish-speech/`), the base weights (`s2-pro/`), a copy of the voices directory that holds what the data root's holds
  and nothing more (「Building and updating them」), and `spoken/` (`0700`), where a
  call's request and answer stand while it is under way. The token is `.config/bmo-voice/token`, `0600`.

### Which node speaks a line

- **The arbiter's master says which node speaks a line** (`docs/boundary-api.md`, 「The voice servers and the
  card」): every synthesis asks it for one card of `voice`, naming no node, and is spoken on the node of the card
  granted. The master grants a card where `voice` stands with no demand on it and holds one demand on a card at a
  time, so syntheses set off together are spoken side by side where `voice` stands on several nodes, and one after
  another where it stands on one.
- **The card is held for the whole of the line** and given back as the line ends, spoken or failed.
- **Waiting for a card has no end but its grant:** in the line behind the demands asked before it, while every card
  of `voice` is in use or held by a claim or a lower tier, or while the master is not reached. The synthesis stays
  `waiting`, and its `waitingOn` says why.
- **The speaking ends** when the node answers with the line's sound or with a failure, or when one of the engine's
  clocks ends it: the node not answering a call, or the line standing still on the node, its stage and every line of
  its server unchanged for the span (`docs/boundary-api.md`, 「The clocks」). A line that keeps moving is spoken
  however long it is.
- **On the node** the server waits for its turn in the card arbiter's hold queue through the turn client, and once
  the turn has come, for the card's memory to take the model, writing each of those stages where the engine reads
  it (「How a line crosses」). Where the node's arbiter
  gives the voice no place on the card it answers 503, and the run reads its demand again until the card is granted
  again and asks the line of that card's node once more.
- **A line the engine lets go of** ends on the node too: its asker is ended and the server drops it rather than
  take the card for it (「How a line crosses」).
- **A granted node out of reach fails the run at once,** naming the node and what it met. It is not spoken on the
  operations machine's card instead: a line quietly spoken elsewhere would hide the fault.

### Building and updating them

- **Each verb of `scripts/voice-node.ts` acts on every voice node, or the one `--node` names,** side by side, each
  output line opening with the node's name.
- **`setup`** builds the engine environment and places the base weights (「The environments」, 「Where the weights
  live」): it installs uv where missing, refuses a node whose driver runs no CUDA 12.9 or whose card holds less than
  12 GB, checks out `fish-speech` at its pinned commit and builds its environment apart on the node, its output in
  `bmo-voice/setup.log`, and carries the weights the node lacks. The build is waited for until it writes its exit,
  or until its process has gone without one, which fails the setup; a second setup on the node waits for the first.
- **`push`** copies the server file, the voices directory and the token, writes the unit, restarts it, waits until it
  answers its health or its process has ended (its unit failed or stopped, or restarting it), and leaves a stamp of
  what it brought, `bmo-voice/pushed`.
- **The node's voices directory is made the data root's own on every push.** The voices are packed whole, every
  file but a training stage's resume state, and the pack is unpacked on the node into a folder apart beside the
  voices directory, which then takes the directory's place whole: a voice folder or a file the data root no longer
  holds is gone from the node, and one it still holds stands as the data root has it. A pack that does not unpack
  leaves the node's voices directory as it stood. The push touches nothing under `bmo-voice/` beyond the voices
  directory, its pack and the two folders of its own beside it, `voices.incoming/` and `voices.previous/`, which a
  push left halfway clears first; the engine environment, the base weights and `spoken/` stay as they are.
- **`sync`** is push where it is due: only where a node's stamp differs from what a push would bring now. Every
  deployment runs it once the service answers (`docs/deploy.md`), so a change to the server or a newly installed
  voice reaches every node; a sync that pushes restarts that node's server.
- **`health`** asks each server what it holds; **`speak --text '<words>' --wav <path>`** speaks one line in the
  current voice or the one `--voice` names, on a free node where `--node` names none, asking the nodes again every two
  seconds until one is free.
- **`adapter`** answers the card arbiter (`docs/boundary-api.md`, 「The node scripts and the card adapter」):
  `install` puts the node last on the list, runs `setup` and `push` and speaks there the check line of
  `data/ko/voice-node.toml`. On a node whose card lock another occupant holds as the check line would be asked, the
  arbiter never makes that occupant yield for it: there the install stands on the server answering its health on
  the card's device with its weights checked, says that the check line waited, and the first line the master grants
  on the node is its first spoken one. `uninstall` takes
  it off the list and stops and disables its unit, keeping its installation; `start`, `stop` and `health` act on its
  unit and server; `placed` reads the list.
- **The unit** declares the server to the node's card arbiter as `BMO_CARD_SERVICE=voice`, and names the arbiter's
  own installation, `~/bmo-card`, on the server's import path: the server waits its turn for the card through the
  turn client the arbiter installs there, and takes the card lock as it comes on a node without it.

### How a line crosses

- **The request goes in on the node's standard input,** never on a command line. The node writes it into `spoken/`
  and starts the asker apart in a process group of its own, `voice-fish.py --ask`, keeping its process id beside the
  call's files; the asker posts the line to the server on loopback with the token and the call's stage file, and
  writes the answer's wav beside it with one line of JSON: the status, the reason, the headers.
- **The server writes the line's stage** into the call's stage file each time it changes, and never otherwise:
  behind another line on the server, waiting for its turn, waiting for room on the card with the memory free and
  needed, loading the voice, and each piece spoken of how many. Each stage is one line of JSON, its kind, its count
  of steps and an English sentence; the words of the line are never in it. A stage file outside `spoken/` is
  refused.
- **The operations machine hears of that line** by waiting on the asker's lock on the node, each wait a short piece
  inside what a hub node lets a command run, asked again until the asker lets go, each look reading the line's stage
  and the newest stage file of every call in `spoken/`, the moment the server last moved any line; then it fetches
  the wav a slice at a time, four MiB to a command, every byte counted back, and removes every file of the call.
- **A call the operations machine lets go of,** ended by a clock, a stop or a failure, has its asker's process group
  ended and its files removed. The server reads the asker's connection before it takes the card and while it waits
  for room, and drops a line whose asker has gone, answering nothing. Each call first sweeps
  away the files a call left behind once its asker has let go of its lock and nothing of it has been written for an
  hour; a call whose asker still holds its lock is never swept, however long it runs.
- **Why apart:** a hub node stops a command after five minutes, and a long line from a cold server can take longer.
- **How a failure is named:** unreachable (the shell, the hub or the server not there), refused (a wrong token, a
  voice the node does not hold), failed (the line not spoken), a bad answer (not a wav).

### What it answers

- **Every call carries the bearer token,** `voice/voice.token` under the data root, made by the first `push` as
  `sk-bmo-` followed by random hex (a bare one made before keeps working) and copied to every node; its rotation is
  `docs/boundary-api.md`, 「Tokens」; it never goes into a database, a log, a command line or an environment variable.
- **`POST /speak`:** a line and the voice as a name under the voices root, with `seed`, `style`, `sentences` and
  `language`, the language the line is said in, which picks its delivery clip (「The voices」). The
  answer is the spoken line as a 48 kHz 16-bit wav, peak-matched, with its length, load time, speaking time and
  checkpoint in its headers. The line is spoken whole however many characters it holds; only the request's body is
  bounded, at 1 MiB, read no further than that. A path leaving the voices root, a voice the node does not hold, a
  voice whose `voice.toml` names another engine, nothing to say, a `style` carrying a bracket or longer than 300
  characters, or a `language` that is not two or three lower-case letters is refused before any model loads.
- **`GET /health`:** the checkpoint loaded, whether a line is being spoken, whether the model is on the card, the
  device and VRAM held, the card's free memory (asked of `nvidia-smi`, opening no CUDA context), whether
  other work holds the card lock (read from the kernel's lock table, never by taking it), whether the server holds
  the card between lines, and whether it has room: 11.0 GiB free to load the model, the memory the server's own
  process holds on the card counted as free, since it is the server's to use and stays on the card after the model
  is let go.
- **`503`:** the node's card arbiter gives the voice no place on the card; nothing was loaded or spoken.
- **`500`:** the line failed while it was spoken. The answer names the failure's kind, its message and the frame of
  the mouth's own code it was raised in, which the engine writes into the synthesis's failure; the node's journal
  holds the whole traceback.
- **A line's words are never logged** on the node.

### How it holds the card

- **The model stays on the card between lines** until another occupant asks for the card, and off the card it stands
  nowhere: the server keeps no copy of it in host memory, pinned or not, so a card given away costs the node's memory
  nothing beside the server's own process. The next line loads it from the disk (「How the model is loaded」). The
  key-value caches are scratch every piece writes before it reads: they stay on the card from piece to piece while
  the model stands, are let go before a long piece's codec pass (「What a long line takes of the card」) and with the
  model, and are made again, on the card, by the next piece.
- **After each line** the server asks the arbiter whether the next line waiting still stands first; while it does,
  that line is spoken with the model still up. **With no line waiting the turn rests,** the model and the lock kept.
- **It gives way the moment another occupant asks** or a claim begins: the model's weights are let go whole, off
  the card and out of host memory, its frame kept without them (「How the model is loaded」), the C heap trimmed, and
  the lock and the ticket are given back. With no model left
  to rest on the card, the server asks for no ticket until its next line comes.
- **A line being spoken is never given way under:** the model is let go only between lines, under the line's own lock,
  once the line in hand has ended. A line that was waiting behind it when the card went elsewhere asks in line for
  the card and loads the model when its turn comes.
- **The card lock is `~/.gpu.lock`,** held under `flock` by every service that puts work on the card; it goes with
  the process, so a server that falls over never leaves the card locked.
- **The model loads on the first line,** not at start (「How the model is loaded」), on the first line after the server
  gave way, and on a line in another voice. A line comes back the same whichever way the model stood.
- **A line that fails lets the model go whole,** and so does a load that failed half way.

### What a long line takes of the card

- **No count of characters bounds a line.** The mouth speaks a line piece by piece, so what a line takes of the card
  is what its longest piece takes; what grows with the line is only the sound held in host memory until it leaves,
  about 10 MiB a minute, and the time it takes, which no clock bounds while its pieces keep coming. The engine bounds the line itself, at the
  30,000 characters of spoken words a synthesis holds (`docs/boundary-api.md`, 「Syntheses」), and hands it to one
  server whole.
- **A line is cut into pieces:** a row that speaks a sentence at a time speaks each sentence as one piece, and any
  other row speaks a line in passes of whole sentences of up to 240 characters, 0.3 seconds apart.
- **No piece is longer than 340 characters.** A sentence longer than that is cut at its clauses — after a comma, a
  semicolon, a colon or a dash before a space — and its clauses gathered in order into parts each as long as it can
  be within 340, each part one piece; a clause longer than 340 alone is cut at the last space within the limit. A
  cut never leaves a word out and never falls inside one. The bound is what the codec takes of the card: it makes a
  piece's sound from its frames in one pass, its memory growing with the piece's length, beside the 9.4 GiB the
  model and the codec keep. On a 4070 the sound of 1,000 frames fits beside them alone and 1,050 does not; dense
  text, English names and figures among Korean, runs up to 2.7 frames a character, so 340 characters is at most
  about 920 frames, and far inside the 2,048 a piece may generate.
- **The key-value caches stay on the card from piece to piece,** 453 MiB at the context above, so the frame step's
  graph stands for the whole of a card turn. They are let go, with the graph, and the allocator's cache emptied,
  only before the codec pass of a piece of more than 600 frames: on a 4070 the sound of 750 frames fits beside the
  caches and 800 does not, and 600 leaves a fifth of that to spare.
- **Every piece carries one reference, the same through the line.** Where the voice has a delivery clip
  (「The voices」), that clip is the reference of every piece, the first among them: its words and the codes the
  codec reads from it as the model is loaded. Where it has none, the first piece of a line is asked as a bare
  conversation, its text and nothing more, and every later piece is asked with the first piece as its reference: its
  words and the codes the model generated for them, in the place S2-Pro reads a reference from. The model ends a
  piece the way its reference ends, so a reference cut short makes the piece after it stop short too; a piece asked
  bare ends on the voice's own fall, so only such a piece is ever carried. One sentence's sound is all the prompt
  holds, inside the 1,024 tokens the context leaves it; a piece whose text would not fit beside the first piece is
  asked bare. Every piece is spoken on the line's seed.
- **A piece that stops short is spoken again.** A piece whose voice is still loud in its last 30 ms, within
  30 dB of its loudest frame, with under 100 ms after its last loud frame, was ended by the model before its last
  syllable fell away. It is asked once more on the same reference, on the seed after the line's, so its delivery
  stays the line's; only where that take stops short too is it asked with no reference, on the line's seed, and
  that one is kept.
- **A piece the card runs out of memory for is spoken once more,** as its sentences one by one on an emptied cache,
  each cut at its clauses into parts of at most 170 characters; only a second shortfall fails the line.

## The speech server

- **It is a speech API in the shape of OpenAI's,** `synth/voice-speech.py`, whose one model is `supertonic-rvc`:
  Supertonic 3 reads the line in one of its built-in voices and Applio's RVC v2 converter gives it an installed
  voice's timbre. The engine forwards to it every model but its own (`docs/boundary-api.md`, 「The speech API」), and
  any client of that shape may call it.
- **It listens on the address `[speech_server]` names,** on each voice node's loopback, over plain HTTP, and is
  reached only through that node's shell: the engine and the scripts ask it from the node. Every call
  carries its token as the bearer: the one in `voice/speech.token` under the data root, made the first time the
  scripts want it, of which `push` leaves the node its own copy, `~/.config/bmo-voice/speech.token`.

| Route | What it answers |
|---|---|
| `POST /v1/audio/speech` with `model`, `voice`, `input`, `response_format?` | the line whole, OGG/Opus at 48 kHz; `opus` is the one format |
| `GET /v1/models` | the list, `supertonic-rvc` alone |
| `GET /v1/voices` | `voices`, the installed voices' names |

- **A refusal is `{"error": {"code", "message"}}`:** `unauthorized` (401), `bad-request` (400), `unknown-model`
  (400), `unsupported-format` (400), `unsayable-input` (400, characters Supertonic reads none of),
  `voice-not-installed` (404) and `speaking-failed` (500).
- **A voice is installed by name,** a folder under `bmo-voice/speech-voices/` on the node holding the RVC
  `model.pth`, its `model.index` and `voice.toml`: `engine = "supertonic-rvc"`, `base_voice` (the Supertonic voice
  that reads), `language` (the language Supertonic reads in), `f0_median_hz` (the median pitch of the voice),
  `index_rate` and `protect` (RVC's own). The folders are read at every call, so an installed or replaced voice is
  spoken in from the next line on with nothing restarted. A voice stands on that node alone: no push of this server
  or of the voice servers carries or clears it.
- **A line is read a sentence at a time,** cut as the mouth cuts one, each sentence shifted by the whole semitones,
  an octave at most either way, that bring its median pitch to the voice's `f0_median_hz`, and the sentences are
  joined with a pause.
- **Each line is spoken by a process of its own, one at a time,** which tries the card lock (「How it holds the
  card」) once, without waiting: where it gets it, the converter runs on the card until the line ends; otherwise, and
  again from the start where the card runs out of memory, it runs on the processor. Supertonic runs on the
  processor. It asks the card arbiter for no turn and never makes a resting model give way, the engine holding a
  card of `voice` from the master for each line it forwards, and between lines nothing of it is on the card. The line's words are never logged.
- **Its environment** is `bmo-voice/applio/`, Applio checked out at the commit `synth/speech.toml` pins with its
  virtual environment inside, which also holds the Supertonic package that file pins; Supertonic's model stands in
  `bmo-voice/supertonic/`.
- **`scripts/voice-speech.ts` builds and feeds it,** on the node `--node` names or else `[speech_server]`'s: `setup`
  builds the environment and fetches the models; `push` copies the server file and the token, writes the unit
  `bmo-voice-speech.service`, restarts it, waits until it answers on its node, and leaves the stamp
  `bmo-voice/speech-pushed`; `sync` pushes only where that stamp differs; `install <name> --from <folder>` carries a
  voice's three files, checks each by its digest, puts the folder in place whole and asks the server to list the
  name; `voices` and `health` ask the running server.

## What the sound carries

- **Nothing is laid over the voice:** no band filter, bit reduction, noise or imitation, on any road. The one change
  is the rate: the codec speaks at 44.1 kHz and OGG/Opus is written at 48 kHz, so the mouth resamples the line once,
  band-limited, before it leaves.
- **Every piece is levelled to one loudness** before the line is joined: its RMS over its voiced frames, those
  within 40 dB of its loudest, is brought to −20 dBFS, so no sentence stands louder or quieter than the next.
- **The mouth then matches the whole line's peak to 0.95,** one gain for all of it, and **the encoder only ever
  lowers:** a sound over the ceiling is scaled down whole rather than clipped, one under it written exactly as it
  arrived. Length is untouched.

## How a voice is measured

- **Intelligibility:** `synth/voice-cer.py` draws a voice's clips from a voice node's server, through
  `scripts/voice-node.ts speak`, of the sentences in `synth/voice-cer-sentences.json`, transcribes them with Whisper
  and compares them with the originals character by character, both sides first matched to their spoken spelling.
- **In English:** `--language english` draws the sentences of `synth/voice-cer-sentences-en.json` as English lines,
  transcribes them in English, and gives each clip the share Whisper's own language guess gives English. An accent
  carried over from another language lowers that share where the error rate does not move, so it is how a voice's
  English is told apart from its English spoken with a Korean accent.
- **What the delivery clip does to an English line,** measured on the served voice with its six English sentences
  three draws each: on its Korean clip, Whisper gives English 98.4% of its guess on average and Korean 0.72%, at
  most 3.9% on one clip; bare, English 99.2% and Korean 0.28%; on its English clip, English 99.0% and Korean 0.42%,
  14 of its 18 clips heard as less Korean than the same line and seed on the Korean clip. The error rate is the same
  on all three, 1.8% to 2.1%. So an English line is spoken on the voice's English clip, which keeps the delivery
  one line to the next that a bare line does not.
