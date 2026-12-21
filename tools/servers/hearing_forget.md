# voice/hearing_forget

Removes a learned mishearing, one that corrects what it should not. The next live hearing is no longer corrected by
it.

    bmo use voice/hearing_forget --json '{"heard": "<the row's misheard words>"}'

- `heard` (required): as `voice/hearings_learned` lists it; matched whatever its case.

The answer is `forgot <heard>`. An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `not-found` in the JSON | No row stands for those words; list them with `voice/hearings_learned`. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
