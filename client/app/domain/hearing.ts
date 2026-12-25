// The words the transcriber mishears (docs/boundary-api.md, 「Hearing corrections」), read page after page.

import { relayAddress } from "bmo-ui/app/domain/relay";

import { SERVICE } from "./engine";

export interface HearingCorrection {
  heard: string;
  meant: string;
  hitCount: number;
}

const PAGE = 200;

const route = (path: string): string => relayAddress(SERVICE, path);
const rowRoute = (heard: string): string => route(`/hearing-corrections/${encodeURIComponent(heard)}`);

export async function readCorrections(): Promise<HearingCorrection[]> {
  const rows: HearingCorrection[] = [];

  for (let after: string | null = null; ; ) {
    const page: { items: HearingCorrection[]; more: boolean } = await $fetch(route("/hearing-corrections"), { query: { limit: PAGE, ...(after === null ? {} : { after }) } });

    rows.push(...page.items);

    if (!page.more || page.items.length === 0) return rows;

    after = page.items.at(-1)!.heard;
  }
}

export async function addCorrection(heard: string, meant: string): Promise<void> {
  await $fetch(rowRoute(heard), { method: "PUT", body: { meant } });
}

export async function dropCorrection(heard: string): Promise<void> {
  await $fetch(rowRoute(heard), { method: "DELETE" });
}
