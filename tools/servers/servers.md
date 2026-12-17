# voice/servers

Lists the voice nodes and the voices each one has installed. It takes no arguments.

    bmo use voice/servers --json '{}'

The answer is plain text, one line per voice node in the node list's order:

    <node>: <state>; voices: <voice>, <voice>

`state` is `running` where the node's speech server answers and `absent` where it does not; `none` means no voice is
installed there or the server did not answer. The last line says where a line is spoken now: on a listed node's voice server, or nowhere when no node is
listed (every synthesis then fails).

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `voice/servers takes no arguments` | Call it again with `{}`. |
| `the voice's settings do not read` or `the voice's token does not read` | The voice service is not set up on this machine. Report the sentence to the owner; do not read the settings or the token yourself. |
| `neither BMO_VOICE_SETTINGS nor HOME is set, ...` | The tool host's environment is incomplete. Report the sentence to the owner; do not set either variable yourself. |
| JSON with `status`, `code` and `error` | The engine refused; act on `error`. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
