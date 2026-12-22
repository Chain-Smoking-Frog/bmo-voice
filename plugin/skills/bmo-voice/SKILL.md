---
name: bmo-voice
description: How the hosted voice tools make your own voice, another voice and a written sound file, and how the bmo-voice MCP tools speak a text, transcribe spoken files, read a text into a script and list the voices, with each tool's arguments and each refusal's next step.
---

# bmo-voice

The voice engine keeps trained voices and speaks text in them on the voice nodes' servers. A synthesis is
answered at once; its sound follows, and the synthesis says when it is done.

Write the line as you would write it for the eye. The engine first converts it mechanically, with no model: its
name table says the names it holds a reading for (`BMO` as 비모, `ahas` as 하스), its rules say every number, date,
unit and capital-letter abbreviation that has one settled reading, and the converted words are what the voice says.
What the conversion cannot say it leaves as written, so you review the reading once before you send: run
`voice/convert` on the line, read what it `left`, and send the words as the ear says them in `spoken`. A name worth
keeping is set once with `voice/reading_set`, and the next line says it with no help.

## Hosted tools

- **Your own voice in the room you answer** is the receiver's `bmo/speak`: `bmo use bmo/speak` says your round's
  answer in the neutral voice, `bmo use bmo/speak --arg emotion=<a feeling>` only where the person asks for one.
  Write that answer as you would say it aloud.
- **A sound that is not you speaking** (another voice, words read in a voice that is not yours, a sample) is
  `voice/generate`:

      bmo use voice/generate --json '{"voiceName": "<voice>", "text": "<the words>"}'

  Optional: `spoken` (the words as you wrote them for the ear after `voice/convert`), `emotion`, `language`
  (`ko` or `en`) and an absolute `path`. It waits for the sound and answers the
  file it wrote. Send that file into the room with `bmo/file` and no caption, your words about it in your answer.
  It is generated media: your face does not move for it.
- **What the conversion makes of a line, before you send it:**

      bmo use voice/convert --json '{"text": "<the words>"}'

  It speaks nothing. It answers the converted words, each word it `changed` with the rule that said it, each word it
  `left` with why, what the check `found`, and the `spoken` words the voice would be handed. Pass `spoken` too to
  have your own words checked the way the engine checks them; `language` is `ko` or `en`.
- **How the voice reads a name from now on:**

      bmo use voice/reading_set --json '{"written": "<spelling>", "ko": "<Korean reading>", "en": "<English reading>"}'

  A Korean reading has no roman letter and an English one no Hangul; an empty one leaves the spelling as written.
  It applies from the next line on and replaces the row the spelling already has.
- **The voice nodes and the voices each has installed:** `bmo use voice/servers --json '{}'`.
- **The sound of a line you took in under your own `key`**, written to a file:

      bmo use worker/voice_sound --json '{"synthesisId": <id>, "key": "<your key>", "path": "/absolute/path/line.ogg"}'

  The synthesis must be `done` and taken in under that same `key`.

An answer with `isError: true` is a refusal and its text says why. Each tool's manual lists its refusals with
what to do next.

## MCP tools

These reach the engine directly, for a harness that holds the `bmo-voice` MCP server.

### Speaking a line

1. `voice_voices` lists the trained voices: each one's `name`, `language`, `checkpoint`, `engine`, `served`,
   `emotions` and `changedAt`. Pick a voice whose `served` is true.
2. `voice_synthesize` with `{"voiceName": "<name>", "text": "<the words>"}`.
   - `voiceName` (required), `text` (required): the written words, what people read of the line.
   - `spoken`: the words the voice says. Leave it out and the engine says the mechanical conversion of `text`, with
     what the conversion left as written. Give it where you reviewed the conversion (`voice/convert`) and hold the
     exact words to be said: they stand to the check, so a word no voice says, an address, a path, code or markup in
     them is refused, the sentence naming the first one.
   - `language`: `ko` or `en`; default: English where more of the words are English than Korean, Korean for
     any other mix, the voice's own language for a line of neither.
   - `emotion`: optional.
   - `seed`, `style`: taken and not used; a speech API takes neither.
   - `key`: your own name for the line. Asked again with a `key` whose synthesis has not failed, the engine
     answers that same synthesis and speaks nothing new, so a retry never speaks the line twice. With a `key`
     whose synthesis failed, or with no `key`, it takes in a new synthesis every time.
   The answer is the synthesis: its `id` and `state`, `waiting` or `speaking`.
3. `voice_synthesis` with `{"synthesisId": <id>}` until `state` is `done`, `failed` or `stopped`. A `done` one
   has `durationMs` and its `spoken` words. One still running says what it waits on in `wait` and `waitingOn`.
   Read it at least every two minutes: one its caller has not read for two minutes fails as its caller gone.
   A `failed` one says why in `failure`.
4. The MCP server has no tool for the sound itself. Write it to a file with `worker/voice_sound` (above), passing
   the `key` you gave in step 2.

### Taking spoken files down

`voice_transcribe` with `{"language": "ko", "files": ["/path/one.ogg", "/path/two.ogg"]}`. The paths must be
readable on the engine's own machine. It answers at once with the transcription's `id` and state `waiting`.
Read it with `voice_transcription` and `{"transcriptionId": <id>}` until `state` is `done` or `failed`; a
`done` one has `text`, one file's words to a line, in the order given. Read it at least every two minutes: one its
caller has not read for two minutes fails as its caller gone. Transcriptions run one at a time, so one may stay
`waiting` behind another.

### Reading a text as it is to be said

`voice_script` with `{"text": "<the text>", "language": "ko"}` answers `script`, the text made speakable by the
engine's reading rules, and its `sentences` in order. It asks no model and uses no card. The conversion of the
voice names and figures is `voice/convert`, a hosted tool.

### MCP refusals

A refusal's text is JSON with `status`, `code` and `error`, the engine's sentence. Match on `code`:

| `code` | What to do |
|---|---|
| `not-found` | No voice, synthesis or transcription has that name or id. List the voices with `voice_voices`, or check the id the first answer gave. |
| `retired-voice` | The voice is not served. Pick one whose `served` is true. |
| `bad-request` | Fix the argument the sentence names and call again. |
| `unknown-emotion` | Pick one of the voice's `emotions` from `voice_voices`, or leave `emotion` out. |
| `unconverted-run` | The words you gave in `spoken` hold a word no voice says, which the sentence names. Call again with `spoken` left out, or with that word written as a voice says it. |
| `spoken-too-long` | The converted words run past 30,000 characters. Send the line in parts. |
| `unreadable-source` | The file is not one the engine can read. Pass a readable sound file. |
| `unauthorized`, `forbidden` | The server took no key or token the call carried. Report it; do not read a key or a token yourself. |
| `failed` | The engine failed; act on the sentence, or report it. |

JSON with `error` and no `code` means the engine could not be reached. Try once more; if it still fails, report
that the voice service is down. A synthesis that could not be spoken ends with `state` `failed`: act on its
`failure`. Where the `failure` says the words were not converted, the name table did not answer: ask again with a new
`key`.
