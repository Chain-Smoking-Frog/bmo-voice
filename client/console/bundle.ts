import VoiceFrame from "../app/components/VoiceFrame.vue";
import VoiceHearing from "../app/components/VoiceHearing.vue";

import "./screens.css";

import type { ConsoleBundleModule } from "bmo-ui/shared/console-manifest";

// The console bundle's module (bmo-ui's `docs/console-bundles.md`): no screen of its own, the briefing's player
// beside whatever screen stands, and the settings window's section of hearing corrections.
const bundle: ConsoleBundleModule = {
  routes: [],
  panels: { player: VoiceFrame, hearing: VoiceHearing }
};

export default bundle;
