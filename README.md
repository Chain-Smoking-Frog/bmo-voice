**English** | [한국어](README.ko.md) | [日本語](README.ja.md) | [简体中文](README.zh-CN.md)

# bmo-voice

The voice engine, as one service of its own:

- **the voices:** voices kept by name, each a voice of a speech API in the shape of OpenAI's `/v1/audio/speech`;
  the retired Fish S2-Pro and VoxCPM2 voices kept as data and never served;
- **synthesis:** a text spoken in a trained voice on one of the voice nodes, the sound following the answer
  at once;
- **transcription and encodings:** spoken files taken down in one language, and a reference recording
  written out as a sound;
- **script readings:** a text made speakable by the engine's own reading rules;
- **the speech server:** Supertonic reading a line and an RVC voice giving it its timbre, on every voice node, set
  up, fed and placed by this repository's node scripts;
- **training lines:** the lines a voice is trained on, written in the agent's manner; the training itself is done
  outside this repository;
- **the script studio:** the screen and server where the lines a voice is trained on are recorded from the
  original material, with its Korean language pack in this repository;
- **briefings:** a line spoken for a room and kept with its room, its line and its moment, told on the event
  stream for its listeners to play; its caller decides when one is spoken and what it says;
- **the harness plugin:** the `bmo-voice mcp` MCP server and the `bmo-voice` skill;
- **the hosted tool:** `voice/servers` on the tool host, for a session kept off the engine's port, answering
  which voice nodes are listed and whether their speech servers answer.

Every other unit is reached through standard APIs alone (`docs/boundary-api.md`), and of other repositories
only the base libraries `bmo-chain`, `bmo-chat`, `bmo-chat-client`, `bmo-ui` and `bmo-text` may be depended on.

## Models

The repository holds no weights. A voice node needs:

| What | Where it comes from | Licence |
|---|---|---|
| Supertonic 3, which the speech server reads with | [`Supertone/supertonic-3`](https://huggingface.co/Supertone/supertonic-3) at the revision `synth/speech.toml` pins; its `setup` fetches it | OpenRAIL-M |
| Applio, the speech server's RVC converter | [`IAHispano/Applio`](https://github.com/IAHispano/Applio) at the commit `synth/speech.toml` pins | MIT |
| Qwen3-ASR, for the speech server's hearing | [`Qwen/Qwen3-ASR-1.7B-hf`](https://huggingface.co/Qwen/Qwen3-ASR-1.7B-hf) at the revision `synth/speech.toml` pins; its `setup` fetches it | Apache-2.0 |
| Whisper, for the transcriber and measuring a voice | [`openai/whisper-large-v3-turbo`](https://huggingface.co/openai/whisper-large-v3-turbo) | MIT |
| A trained voice, an RVC model | yours, or BMO's own, [`ahas-io/bmo-voice`](https://huggingface.co/ahas-io/bmo-voice), which the install fetches | as its Hugging Face page states |

## Folders

| Folder | What it holds |
|---|---|
| `data/` | Language material the code reads by language, `data/<language>/`; every Korean line of it is in `korean-ledger.json` |
| `client/` | The console bundle: the briefing's player and the hearing corrections a console draws |
| `deploy/` | The units the testbed's deployment keeps, the voice service and the script studio |
| `docs/` | The documents, which come before the code: start with `docs/layout.md` |
| `plugin/` | The harness plugin's skill, `plugin/skills/bmo-voice/` |
| `policy/` | The engine's own policy values, `policy/voice.toml` |
| `prompts/` | What the engine's own model runs are told: the training lines' writer, in English |
| `scripts/` | The node scripts, a Bun project of its own: the speech server's setup, push, sync, health, voice install and card adapter on the voice nodes, a voice installed and checked, the voice names, the training lines written |
| `src/` | The crate: the settings, the store, the event log, the client, the MCP server, the OpenAPI document, the script rules, the voice nodes, the routes, a document's narration, the script studio's server, and the `voice-server`, `bmo-voice` and `script-studio` binaries |
| `studio/` | The script studio's media tools, a Bun project with Python scripts beside it (`studio/lib/`, `studio/scripts/`), and its screen, `studio/client/`, a Nuxt project on bmo-ui |
| `synth/` | What speaks: the speech server and its pinned environment (`speech.toml`), the encoder, the transcriber, the tool entries and their schemas, and the frozen package list of the voice environment |
| `tests/` | Every test of the repository's crate and of its node scripts, whatever its language |
| `tools/` | The voice's hosted tools, each a crate of the workspace with its manifest, schema and tests: `tools/servers/`, the `voice/servers` entry a session reads the voice servers through |
| `weights/` | The declarations of the voice's weights: the speech server's card declaration and where the voices stand; never the weights themselves |

## Tests

Tests live in `tests/`, never beside the code, a hosted tool's in its own folder's `tests/` and the studio screen's in
`studio/client/tests/`, which its project's own check runs after its type check. The node scripts' tests,
`tests/*.test.ts`, are run by `bun test` from the repository's root and type-checked with the scripts. The testbed's `personal-data` check holds the personal-data rule
(`docs/PERSONAL-DATA.md`): no tracked file holds a mail address, a home path, a
telephone number, a token or a private network address.

The Python tests (`tests/*.py`) run on an interpreter of their own, `tests/.venv`, which the declaration's setup
makes with `uv` from `tests/python-requirements.txt`, the voice environment's own versions of the packages they read,
so they run on whatever machine the suite is placed on; `BMO_VOICE_PYTHON` names another interpreter instead.

The tests that run a model in the process load the ONNX runtime from `tests/.onnxruntime`, which the declaration's
setup lays with `scripts/onnx-runtime.sh`, the script a release lays its own with.

## Personal data

No file of the repository holds personal data. A value belongs to the installation's settings, an example uses
a neutral name, and the testbed's `personal-data` check holds the rule `docs/PERSONAL-DATA.md` states.

## Checking a change

- `cargo check --workspace --all-targets`: the static check, of the crate and the hosted tools.
- `bmo-testbed check personal-data`: the personal-data check.
- `bunx tsc --noEmit` in `scripts/`: the scripts' static check.
- `bun run check` in `studio/client/`: the studio screen's static check, then its tests.
- `bunx tsc --noEmit` in `studio/` and `python3 -m py_compile studio/scripts/*.py`: the studio tools' static
  checks.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: the review.

## Version

The version is the set's, read off the git tags when a build is made; the root manifest's workspace version is
a placeholder that never moves (`docs/boundary-api.md`, 「Versions」).
