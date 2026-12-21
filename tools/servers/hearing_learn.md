# voice/hearing_learn

Records a word or phrase the transcriber misheard. Every live hearing from the next one is corrected by it, with no
deploy.

    bmo use voice/hearing_learn --json '{"heard": "<as it was written>", "meant": "<what was said>"}'

- `heard` (required): the words as the transcriber wrote them, at most 64 characters; matched whatever their case.
- `meant` (required): the words that were said, at most 64 characters, other than `heard`.

Record one when the conversation shows that an `[aloud]` line or a voice message's transcription holds a mishearing,
or when someone corrects what you understood.

A row rewrites `heard` wherever a word begins with it, keeping the rest of the word and fitting a Korean particle on
it to the new word. So where `heard` is also a word people really say, or the start of one, record a longer phrase
that holds it. A row for the same `heard` replaces what it meant. Remove a wrong row with `voice/hearing_forget`.

The answer is `learned <heard> -> <meant>`. An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `bad-request` in the JSON | A side is empty or longer than 64 characters, or both are the same; fix the row. |
| `... takes what was heard and what was meant` | Fix the arguments and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
