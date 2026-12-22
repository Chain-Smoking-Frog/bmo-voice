# Deployment

How a commit of this repository goes live. The testbed deploys it from the repository's own declaration,
`testbed.toml`; nothing here deploys itself.

## What a deployment does

- **The release:** the testbed builds the crate's three binaries and the hosted tool's into a release's `bin/`,
  runs the declaration's setup, which makes the Python tests' interpreter (README.md, 「Tests」) and installs the
  Bun projects' packages (`scripts/`, `studio/` and `studio/client/`) from their lockfiles and the base libraries
  packed in their `vendor/` folders (`docs/layout.md`, 「The rules the layout keeps」), and links the settings
  from the data root's `env/voice.toml` as the release's `settings.toml`. Its build steps run on the building
  machine and write into the release: the node scripts' packages, installed without their development ones, as
  `scripts/node_modules`; the pinned ONNX runtime with its licence files, under `lib/onnxruntime/`, which the service
  loads as it first opens a model; and the script studio's screen, generated into `studio/client/.output/public`, where the
  studio's server serves it from. The screen is generated in Korean, from the Korean one of the packs this
  repository holds, `studio/client/i18n/locales/ko.yaml`. No deploy step builds anything.
- **The artifact:** the same release, packed for a machine that builds nothing (bmo-testbed's
  `docs/artifacts.md`), keeps beside the binaries the node scripts with their packages, the `synth/`, `weights/`,
  `data/` and `prompts/` folders they and the service read, the studio's screen and its tools, the harness plugin's
  skill, the hosted tool's placed files, the ONNX runtime under `lib/` and the settings link, and carries Bun as `runtime/bun`. The deploy steps,
  the card adapter and the install's after-steps run that Bun where it stands, and the account's own otherwise.
- **The hosted tool:** before the flip, the release's `voice-servers-tool`, the manifest and its entries' schemas
  and manuals of `tools/servers/` are copied into its `.placed/` and put into the tool host's registry for this
  service with `room.tools` and `room.send` allowed (`docs/boundary-api.md`, 「The hosted tool」). The tool host reads the
  registry's copy, so a session sees the new tool with no restart.
- **The units:** the files under `deploy/`, each kept as a user unit by the testbed and marked for it:
  `bmo-voice.service`, the voice service, the one whose health the deployment waits on; and
  `bmo-voice-studio.service`, the script studio's server on the port its settings name, 3214 where they name none
  (`docs/script-studio.md`, 「Access and service」), restarted by every deployment just before the
  voice service. Each starts only where the data root holds `env/voice.toml`. The voice service's unit allows it
  65,536 open files, and the service raises its own soft limit to its hard one as it starts, so a long line of waiting
  lines never runs it out. A stop waits for each process to end, and none is killed after a span: the voice service
  ends its event streams as it is asked to stop and ends once the calls it is answering have their answers, and the
  studio ends on the signal itself.
- **Health:** the deployment waits until `bmo-voice health` answers 0 (`docs/boundary-api.md`, 「The command
  line」) and the studio, at the address `script-studio address` reads from the release's settings, answers 401 on
  its API without a session and HTML on its screen.
- **After health:** `scripts/voice-speech.ts sync` brings the speech server on every voice node up to date, building
  its environment where a node has none and pushing only where a node's stamp differs, and does nothing where the
  settings name no `[speech_server]` (`docs/voice-plan.md`, 「The speech server」); a failure is a warning, never a
  rollback. Each voice is put there with `install`.
- **The card declaration:** the deploy tree is one of the arbiter's master's declaration roots, so the master
  reads `weights/voice.card.toml` from the release the tree's link names now and runs its adapter, the node scripts'
  own, from the release's `weights/`, on the release's settings. The deployment's arbiter settings name the tree
  among the roots; nothing here writes them.
- **A deployment's own voice and names** are set once by hand, never carried by the repository: its own voice's
  files with `scripts/voice-speech.ts install` and the voice itself with `scripts/voice-install.ts --add` (`docs/voice-plan.md`, 「The voices」), and the readings of the names
  the deployment's other agents and owner go by with `scripts/voice-names.ts --set` or the hosted tool's
  `voice/reading_set`, beside the seed names the table is given, the platform's own `BMO` and `ahas` among them
  (`docs/voice-plan.md`, 「How names are said」).
- **The persona the training lines are written in** is the deployment's own file, kept outside every repository and
  handed to `scripts/voice-lines.ts run --persona` (`docs/voice-lines.md`, 「The speech standard」): who the agent is
  and the world it lives in, how it talks and names itself, the people it may name, and a few invented example lines,
  a long line among them.
- **The proxy:** the script studio's two locations are a settings file the install writes, `proxy/voice-studio.conf`
  under the data root (`install.toml`): the bare path redirected to the one with the slash and everything under it
  passed to the studio's port, with the request's host and scheme handed on, which the studio's origin check and its
  secure cookie read. The web server includes it once, `include <data root>/proxy/*.conf;` inside the server block
  that serves the console, written by a person with root; the install's verification says where it is missing. A
  deployment never touches the proxy, and the repository holds no host's proxy configuration.

## Where things stand

- **The deploy tree** is the testbed's, `~/.local/share/bmo-voice/deploy`, under the root `testbed.toml` names; the
  units run from it and never from a checkout.
- **The data root** is the one `testbed.toml` names; the voice keeps everything under its `voice/` folder
  (`docs/store.md`).
- **A failed step** stops the deployment before the units are restarted, so what is served has not moved.
