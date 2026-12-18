# voice/reading_set

Sets how the voice reads a name, a row of the voice name table. The row applies from the next line any caller sends,
by the mechanical conversion, with no deploy and no model; it replaces the row the spelling already has.

    bmo use voice/reading_set --json '{"written": "<spelling>", "ko": "<in Korean sounds>", "en": "<in English>"}'

- `written` (required): the spelling as lines write it; matched whatever its case.
- `ko`: what a Korean line says in its place, in Hangul with no roman letter; empty to leave the spelling as written.
- `en`: what an English line says in its place, with no Hangul; empty to leave the spelling as written.

Set a row for a name that comes up again and again, and never for one line's context. Check it with `voice/convert`.

The answer is `set <spelling>: Korean <reading>, English <reading>`. An answer with `isError: true` is a refusal and
its text says why.

| Refusal | What to do |
|---|---|
| `refused-reading` in the JSON | A Korean reading holds a roman letter, an English one holds Hangul, or both are empty; fix the row. |
| `... takes the spelling to set a reading for` | Fix the argument and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
