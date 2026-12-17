# Layout

How the repository is laid out, what each part is, and where it runs. Read this first.

## The folders

| Folder | What it holds |
|---|---|
| `data/` | Language material the code reads by language, `data/<language>/`: the reading tables a script is spoken from, the voice names' seed readings, and the Korean the script studio stores in its records. Every line of it is in `korean-ledger.json` |
| `deploy/` | The units the testbed's deployment keeps on the operations machine |
| `docs/` | The documents, which come before the code |
| `plugin/` | The harness plugin's skill, `plugin/skills/bmo-voice/`, saying how the hosted voice tools and the MCP server are used |
| `policy/` | The engine's own policy values, `policy/voice.toml` |
| `prompts/` | What the engine's own model runs are told: the training lines' writer and the spoken words' deriver. English only |
| `scripts/` | The node and training scripts, a Bun project of its own: the voice node install, push, sync, health, speak and card adapter, the speech server's install, push, sync and voice install, a voice installed and checked, the voice names, training stages placed on a card, the training lines written |
| `src/` | The crate: the settings, the store, the event log, the service's client, the MCP server, the OpenAPI document, the script rules, synthesis and the voice nodes, the routes, a document's narration, the script studio's server, and the `voice-server`, `bmo-voice` and `script-studio` binaries |
| `studio/` | The script studio's screen (`studio/client/`, a Nuxt project) and its media tools (`studio/lib/` and `studio/scripts/`, Bun and Python), with their records' shared fixtures |
| `synth/` | What speaks: the Fish S2-Pro mouth and voice server and the engine's pinned install (`engine.toml`), the speech server and its pinned environment (`speech.toml`), the encoder, the transcriber, the intelligibility measure, the tool entries and their schemas, and the frozen package list of the voice environment |
| `tests/` | Every test of the repository's crate and of its node scripts, whatever its language |
| `tools/` | The voice's hosted tools, each a folder of its own with a crate, its manifest, its input schemas and its tests: `tools/servers/`, the `voice/servers`, `voice/generate` and `worker/voice_sound` entries |
| `weights/` | The declarations of the voice's weights: the voice server's card declaration and where the voices and the base model stand; never the weights themselves |

A folder stands only once something is in it. The README's folder table names every top-level folder that
stands, and no other.

## The rules the layout keeps

- **One manifest at the root,** `Cargo.toml`, for the crate and the workspace it heads, whose other members are
  the hosted tools' crates, each listed one line by its folder. A Bun or Python project keeps its own manifest
  and lockfile in its own folder, and is a project of its own to the testbed.
- **A base library a Bun project depends on is packed into that project's `vendor/`,** so a clone of this
  repository installs every project with no other checkout beside it: bmo-ui in `studio/client/vendor/`, as its
  release verb wrote it, and bmo-text's TypeScript package in `scripts/vendor/`, packed with `bun pm pack` from a
  scratch export (`git archive`) of bmo-text's committed main and named by its version and the commit it was
  packed from. A newer copy replaces the old file, and the manifest and the lockfile name it.
- **One crate,** split into modules. A part gets a crate of its own only where it truly has to stand apart: a
  hosted tool, an executable the tool host runs from a placed folder of its own, is one, and builds on the crate.
- **No folder is named after its parent.** A folder's name says what it holds.
- **Tests live in `tests/`,** never beside the code they test; a hosted tool's stand in its own folder's
  `tests/`.
- **A client of another service is one module named for that service:** `src/units/<service>.rs` in the crate,
  `scripts/lib/<service>.ts` in the scripts. The engine's own client, which it publishes, is `src/client.rs`:
  one method for each route of its API. Every client of another unit is temporary, standing until that unit
  publishes its own, so nothing of it is spread over the modules that use it.
- **The build output is kept small:** the root manifest's profiles keep debug information down to line tables, no
  incremental state, and a release stripped of debug information.

## The three binaries

- **`voice-server`:** the service. It reads the settings, runs the store's migrations and serves the routes of
  `docs/boundary-api.md`.
- **`bmo-voice`:** the unit's command and harness plugin: `listen`, `brief`, `brief-attach`, `health`, `mcp` and
  `openapi` (`docs/boundary-api.md`, 「The command line」). A coding harness starts `bmo-voice mcp` as its stdio MCP
  server.
- **`script-studio`:** the script studio's server (`docs/script-studio.md`).

## The hosted tool

- **`voice-servers-tool`** answers the tool host's calls of `voice/servers`, `voice/generate` and
  `worker/voice_sound` (`docs/boundary-api.md`, 「The hosted tool」). The release builds it into its `bin/`, and the
  deployment places it with its manifest and its entries' schemas from `tools/servers/.placed/`.

## Settings

- **One TOML file,** `settings.toml` at the top of the release the running binary stands in, or the file
  `BMO_VOICE_SETTINGS` names. The deployment links it from the data root's `env/voice.toml`. The hosted tool,
  standing in no release, reads it through the deploy tree's link.
- **What it holds** is `docs/boundary-api.md`, 「Settings」: where the service listens and is reached, its token
  file, the database, the data root, the folder of its Python side, and the address and token file of each
  unit it calls: the node service, the arbiter's master, the account service the studio signs in against, agency,
  and the archive a narration is attached to.
- **Every token** stands in its own file under the data root's `env/`, never in the settings, a log, a command
  line or an environment variable.
- **The node and training scripts** read the same file, and the Python under `synth/` is handed what it needs on
  its command line or standard input.

## The harness plugin

- **The MCP server is `bmo-voice mcp`,** a command of the crate, built on the service's own client. Its tools
  are the OpenAPI document's `x-tools`, each a thin call of one route.
- **The skill** `plugin/skills/bmo-voice/` says how the hosted voice tools and the server are used: which voice
  to choose, that the words a voice says are the engine's to work out of what is written and not the caller's,
  how a synthesis ends, and how a refusal reads.

## Where things run

- **The operations machine** runs the service, the command, the script studio's server and the node and
  training scripts, from the testbed's deploy tree (`docs/deploy.md`).
- **Each voice node** runs a voice server, `synth/voice-fish.py` on the engine environment, as the user unit
  `bmo-voice-server.service` the node scripts write there (`docs/voice-plan.md`, 「The voice nodes」).
- **The speech server's node,** where the settings name one, runs `synth/voice-speech.py` on its Applio
  environment, as the user unit `bmo-voice-speech.service` (`docs/voice-plan.md`, 「The speech server」).
- **A training node** runs a training stage as a transient user unit the training scripts start there
  (`docs/voice-plan.md`, 「Where the voice is trained」).

## Tests

Tests live in `tests/`, never beside the code they test, and a hosted tool's in its own folder's `tests/`. The
node scripts' tests are `tests/*.test.ts`, which `bun test` runs from the repository's root. The
personal-data rule is held by the testbed's `personal-data` check (`PERSONAL-DATA.md`); `docs/inventory.md` records
the behaviour the tests are to keep.

A test that needs a store makes a database of its own on the suite's server, the one `BMO_TEST_POSTGRES` names or
else the local socket's, together with a data root of the same name under the temporary folder; the name is
`bmo_voice_test_` followed by the harness's process id and a count. The test drops both when it ends, and fails if
the drop does: the drop first ends the suite role's own sessions on the database and then drops it without forcing,
since forcing needs the right to end other roles' processes, an autovacuum worker's among them, which the suite's
role need not hold. Before a harness process makes its first database it drops every one whose process no longer
runs on this machine and that no session is on, with its data root, so a harness killed before its teardown leaves
nothing behind past the next run. The sweep reads that name and the three a checkout behind this rule still makes
its store tests' databases under, `bmo_voice_briefings_test_`, `bmo_voice_spoken_test_` and
`bmo_item_1923_voice_test_`, each followed by a process id and a count, and no other.
