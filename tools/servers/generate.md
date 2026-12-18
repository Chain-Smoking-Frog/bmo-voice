# voice/generate

Makes a sound of any words in a served voice and writes it to a file, as OGG/Opus. It is generated media, not you
speaking: it moves no face and plays nowhere by itself. Your own voice in a room is `bmo/speak`.

    bmo use voice/generate --json '{"voiceName": "<voice>", "text": "<the words>"}'

- `voiceName` (required): a served voice; a name that is none is refused with the served voices named.
- `text` (required): the words as written, up to 10,000 characters. Write names, numbers and dates as you would
  write them for the eye: the engine converts them mechanically first, by the voice name table and its figure
  rules, and says what the conversion leaves as it is written.
- `spoken`: the words the voice says, where you reviewed what `voice/convert` left and wrote it for the ear; the
  engine checks them and refuses a line that fails (`unconverted-run`).
- `emotion`: one of the voice's emotions; default: the voice's own.
- `language`: `ko` or `en`; default: the language the words are in, else the voice's own.
- `path`: an absolute path to write the file to, inside the folders that are yours to open; default:
  `generated-<synthesisId>.ogg` in the outbox of the room the run answers, or in your own work folder where it
  answers no room. Missing folders are made and a file already there is replaced.

The call waits until the sound is made, up to ten minutes. The answer is
`wrote <path>: <n> bytes of OGG/Opus, <s> seconds in the voice <voice>, synthesis <id>`, then
`The voice said: <words>`. Send the file into the room with `bmo/file` and no caption, and put your words about
it in your answer.

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `no voice is named <voice>; the served voices are ...` | Call again with one of the voices it names. |
| `no voice is named <voice>, and no voice is served` | No voice can speak now. Say so; do not retry. |
| `... takes a voiceName ...`, `... a text that holds something to say`, `... an absolute path to write` | Fix that argument and call again. |
| `synthesis <id> failed: <reason>` (or `stopped`) | Act on the reason; call again once if it names no fault of yours. |
| `synthesis <id> is waiting and has not ended, waiting on: ...` | Ten minutes passed. Say what it waits on; do not retry at once. |
| JSON with `status`, `code` and `error` | The engine refused; act on `error` (`unknown-emotion`: pick one of the voice's emotions; `unconverted-run`: your `spoken` fails the check, write the word it names as the conversion gave it). |
| `<path> was not written: ...` | Pick a path you can write to and call again. |
| `path-outside: ...` | The path is outside the folders that are yours. Name one inside your own folders, in the room you stand in or your own work folder, or drop `path` and take the answer's path. |
| `ground-unknown: ...` | Report it; the tool could not read which folders are yours, so it spoke nothing and wrote nothing. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
