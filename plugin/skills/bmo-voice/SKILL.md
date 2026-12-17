---
name: bmo-voice
description: How the hosted voice tools make your own voice, another voice and a written sound file, and how the bmo-voice MCP tools speak a text, transcribe spoken files, read a text into a script and list the voices, with each tool's arguments and each refusal's next step.
---

# bmo-voice

The voice engine keeps trained voices and speaks text in them on the voice nodes' servers. A synthesis is
answered at once; its sound follows, and the synthesis says when it is done.

Write the line as you would write it for the eye. The engine works the words a voice says out of what was
written: its rules say every name, number and date of the line that has one settled reading, and its review is
asked only about the words no rule can say. A line the rules settle whole is spoken with no model asked at all.

## Hosted tools

- **Your own voice in the room you answer** is the receiver's `bmo/speak`: `bmo use bmo/speak` says your round's
  answer in the neutral voice, `bmo use bmo/speak --arg emotion=<a feeling>` only where the person asks for one.
  Write that answer as you would say it aloud.
- **A sound that is not you speaking** (another voice, words read in a voice that is not yours, a sample) is
  `voice/generate`:

      bmo use voice/generate --json '{"voiceName": "<voice>", "text": "<the words>"}'

  Optional: `emotion`, `language` (`ko` or `en`) and an absolute `path`. It waits for the sound and answers the
  file it wrote. Send that file into the room with `bmo/file` and no caption, your words about it in your answer.
  It is generated media: your face does not move for it.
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
   - `spoken`: the words the voice says. Leave it out and the engine works them out of `text`. Give it only
     where you already hold the exact words to be said: they stand to the same check the engine's own words
     stand to, so a word no voice says, an address, a path, code or markup in them is refused, the sentence
     naming the first one.
   - `language`: `ko` or `en`; default: English where more of the words are English than Korean, Korean for
     any other mix, the voice's own language for a line of neither.
   - `emotion`, `seed`: optional.
   - `style`: optional, a delivery instruction laid over the voice, written in English. One in another language
     is put into English through the gate's translator before the voice reads it; `text` and `spoken` stay as
     written.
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
`done` one has `text`, one file's words to a line, in the order given.

### Reading a text as it is to be said

`voice_script` with `{"text": "<the text>", "language": "ko"}` answers `script`, the text made speakable by the
engine's reading rules, and its `sentences` in order. It asks no model and uses no card.

### MCP refusals

A refusal's text is JSON with `status`, `code` and `error`, the engine's sentence. Match on `code`:

| `code` | What to do |
|---|---|
| `not-found` | No voice, synthesis or transcription has that name or id. List the voices with `voice_voices`, or check the id the first answer gave. |
| `retired-voice` | The voice is not served. Pick one whose `served` is true. |
| `bad-request` | Fix the argument the sentence names and call again. |
| `unknown-emotion` | Pick one of the voice's `emotions` from `voice_voices`, or leave `emotion` out. |
| `unconverted-run` | The words you gave in `spoken` hold a word no voice says, which the sentence names. Call again with `spoken` left out, or with that word written as a voice says it. |
| `unreadable-source` | The file is not one the engine can read. Pass a readable sound file. |
| `unauthorized`, `forbidden` | The server took no key or token the call carried. Report it; do not read a key or a token yourself. |
| `failed` | The engine failed; act on the sentence, or report it. |

JSON with `error` and no `code` means the engine could not be reached. Try once more; if it still fails, report
that the voice service is down. A synthesis that could not be spoken ends with `state` `failed`: act on its
`failure`. Where the `failure` names a word of the line, the engine's review could not say that word to the
end of its tries: write the line again with that word spelled out in the line's language's letters in `text`
and ask with a new `key`.
