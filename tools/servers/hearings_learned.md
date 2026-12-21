# voice/hearings_learned

Lists the misheard words that live hearings are corrected by. It takes no arguments and changes nothing.

    bmo use voice/hearings_learned --json '{}'

The answer is one line a row, `<heard> -> <meant> (hits: <hearings it has corrected>)`, or `nothing is learned yet`.
An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
