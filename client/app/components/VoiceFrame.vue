<template>
  <!-- The voice briefing's player, drawn once beside whatever screen stands. It floats over the area the panel is
       drawn in: the shell holds every layer of what stands in it under a dialog, so the player stands at the page's
       end, at the playing player's layer, in a box laid exactly over that area that is neither seen nor pressed. -->
  <div ref="anchor" hidden />
  <Teleport to="body">
    <div ref="lifted" class="pointer-events-none invisible fixed z-[var(--bmo-layer-pip,150)]" :style="over">
      <BriefingPlayer :area="area" class="pointer-events-auto visible" />
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { useI18n } from "vue-i18n";

import BriefingPlayer from "./BriefingPlayer.vue";
import { useBriefings } from "../domain/briefing";

const { t } = useI18n();
const anchor = ref<HTMLElement | null>(null);
const lifted = ref<HTMLElement | null>(null);
const area = ref<HTMLElement | null>(null);
const over = ref<Record<string, string>>({ display: "none" });

function measure(): void {
  const box = area.value?.getBoundingClientRect();

  over.value = box === undefined ? { display: "none" } : { left: `${box.left}px`, top: `${box.top}px`, width: `${box.width}px`, height: `${box.height}px` };
}

// An open dialog hides the rest of the page from assistive technology, the player's box with it; the player stands
// over the dialog, so the box takes that mark straight off again.
const unhidden = new MutationObserver(() => {
  if (lifted.value?.hasAttribute("aria-hidden")) lifted.value.removeAttribute("aria-hidden");
});
const sized = new ResizeObserver(measure);

watch(lifted, (box) => {
  unhidden.disconnect();
  if (box !== null) unhidden.observe(box, { attributes: true, attributeFilter: ["aria-hidden"] });
});

onMounted(() => {
  area.value = anchor.value?.parentElement ?? null;
  if (area.value !== null) sized.observe(area.value);
  window.addEventListener("resize", measure);
  measure();
});

onBeforeUnmount(() => {
  sized.disconnect();
  unhidden.disconnect();
  window.removeEventListener("resize", measure);
});

useBriefings(t);
</script>
