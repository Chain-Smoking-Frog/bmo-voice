<template>
  <!-- The settings window's section of what the transcriber mishears: each correction, added in a form and taken away
       after a question. -->
  <div class="flex flex-col gap-4">
    <ContentSkeleton v-if="rows === null && failure === ''" :rows="2" list-class="flex flex-col divide-y divide-default" :label="$t('voice.hearing.loading')">
      <div class="flex items-center gap-4 py-3">
        <SkeletonLine width="w-1/3" />
        <SkeletonBar class="ms-auto h-8 w-8 shrink-0 rounded-md" />
      </div>
    </ContentSkeleton>

    <div v-else-if="rows === null" class="flex flex-col items-end gap-3">
      <UAlert class="w-full" color="error" variant="subtle" :description="failure" />
      <UButton color="neutral" variant="subtle" icon="i-material-symbols-refresh" :label="$t('common.action.refresh')" :loading="reading" data-hearing-retry @click="void read()" />
    </div>

    <template v-else>
      <div class="flex justify-end">
        <IconButton size="sm" icon="i-material-symbols-add" :label="$t('voice.hearing.add')" data-hearing-add @click="add" />
      </div>
      <p v-if="failure !== ''" role="alert" class="break-words text-sm text-error">{{ failure }}</p>
      <EmptyState v-if="rows.length === 0" class="py-3" data-hearing-none :text="$t('voice.hearing.none')" />
      <SettingsGroup v-else>
        <SettingsRow v-for="row in rows" :key="row.heard" :label="`${row.heard} → ${row.meant}`" :description="$t('voice.hearing.hits', { count: row.hitCount.toLocaleString(locale) })" data-hearing-row>
          <IconButton size="sm" icon="i-material-symbols-delete-outline" color="error" :label="$t('voice.hearing.delete')" :loading="dropping === row.heard" :disabled="dropping !== ''" data-hearing-delete @click="void remove(row)" />
        </SettingsRow>
      </SettingsGroup>
    </template>

    <SettingsDialog v-model:open="adding" :title="$t('voice.hearing.add')" :dirty="changes">
      <UForm id="hearing-form" :state="form" class="flex flex-col gap-4" autocomplete="off" @submit="void submit()">
        <UFormField :label="$t('voice.hearing.heard')" name="heard" required>
          <UInput v-model="form.heard" class="w-full" :maxlength="MOST" autocomplete="off" data-hearing-input="heard" />
        </UFormField>
        <UFormField :label="$t('voice.hearing.meant')" name="meant" required :error="same ? $t('voice.hearing.same') : undefined">
          <UInput v-model="form.meant" class="w-full" :maxlength="MOST" autocomplete="off" data-hearing-input="meant" />
        </UFormField>
        <UAlert v-if="refusal !== ''" color="error" variant="subtle" :description="refusal" data-hearing-refusal />
      </UForm>

      <template #footer="{ close }">
        <UButton color="neutral" variant="ghost" :label="$t('common.action.cancel')" @click="close()" />
        <UButton type="submit" form="hearing-form" :label="$t('common.action.save')" :loading="busy" :disabled="busy || !ready" data-hearing-save />
      </template>
    </SettingsDialog>
  </div>
</template>

<script setup lang="ts">
import { failureText } from "bmo-ui/app/domain/errors";
import { useOpenedWith } from "bmo-ui/app/domain/form-save";
import { askQuestion } from "bmo-ui/app/domain/question";
import { useI18n } from "vue-i18n";

import { addCorrection, dropCorrection, readCorrections } from "../domain/hearing";

import type { HearingCorrection } from "../domain/hearing";

const MOST = 64;

const { t, locale } = useI18n();

const rows = ref<HearingCorrection[] | null>(null);
const failure = ref("");
const reading = ref(false);
const adding = ref(false);
const busy = ref(false);
const dropping = ref("");
const refusal = ref("");
const form = reactive({ heard: "", meant: "" });
const changes = useOpenedWith(() => ({ ...form }), { open: adding });

// A side's words parted by single spaces, as the service keeps them.
const words = (side: string): string => side.trim().split(/\s+/).join(" ");
const same = computed(() => words(form.heard) !== "" && words(form.heard) === words(form.meant));
const ready = computed(() => words(form.heard) !== "" && words(form.meant) !== "" && !same.value);

async function read(): Promise<void> {
  reading.value = true;
  failure.value = "";

  try {
    rows.value = await readCorrections();
  } catch (error) {
    failure.value = failureText(error, t("voice.hearing.read_failed"));
  } finally {
    reading.value = false;
  }
}

function add(): void {
  form.heard = "";
  form.meant = "";
  refusal.value = "";
  adding.value = true;
}

async function submit(): Promise<void> {
  busy.value = true;
  refusal.value = "";

  try {
    await addCorrection(words(form.heard), words(form.meant));
    adding.value = false;
    await read();
  } catch (error) {
    refusal.value = failureText(error, t("voice.hearing.save_failed"));
  } finally {
    busy.value = false;
  }
}

async function remove(row: HearingCorrection): Promise<void> {
  const sure = await askQuestion({ title: t("voice.hearing.delete_confirm"), item: `${row.heard} → ${row.meant}`, effect: t("voice.hearing.delete_effect"), confirm: t("voice.hearing.delete") });

  if (!sure) return;

  dropping.value = row.heard;
  let refused = "";

  try {
    await dropCorrection(row.heard);
  } catch (error) {
    refused = failureText(error, t("voice.hearing.delete_failed"));
  } finally {
    dropping.value = "";
  }

  await read();
  if (refused !== "") failure.value = refused;
}

onMounted(read);
</script>
