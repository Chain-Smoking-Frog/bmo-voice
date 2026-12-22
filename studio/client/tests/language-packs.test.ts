import { describe, expect, test } from "bun:test";
import { WORDING_KEYS } from "bmo-ui/shared/wording-keys";
import languages from "../i18n/languages.json";

// The English pack answers every key the layer reads (docs/script-studio.md, 「Access and service」): a key a pack
// lacks shows on the screen as the key itself. Each other pack holds the very keys the English pack holds, none empty.

const locales = new URL("../i18n/locales/", import.meta.url).pathname;

const PACKS = Object.keys(languages).map((code) => `${code}.yaml`);

// Every message a pack holds by its dotted key, in the order it holds them.
function messages(node: unknown, prefix = ""): [string, unknown][] {
  return Object.entries(node as Record<string, unknown>).flatMap(([part, child]): [string, unknown][] =>
    child !== null && typeof child === "object" ? messages(child, `${prefix}${part}.`) : [[`${prefix}${part}`, child]]
  );
}

async function read(file: string): Promise<[string, unknown][]> {
  return messages(Bun.YAML.parse(await Bun.file(`${locales}${file}`).text()));
}

function empty([, words]: [string, unknown]): boolean {
  return typeof words !== "string" || words === "";
}

describe("the language packs", () => {
  test("en.yaml answers every key the layer reads", async () => {
    const answered = new Set((await read("en.yaml")).filter((message) => !empty(message)).map(([key]) => key));

    expect(WORDING_KEYS.filter((key) => !answered.has(key))).toEqual([]);
  });

  for (const file of PACKS.filter((pack) => pack !== "en.yaml")) {
    test(`${file} holds the English pack's keys, none empty`, async () => {
      const pack = await read(file);

      expect(pack.map(([key]) => key)).toEqual((await read("en.yaml")).map(([key]) => key));
      expect(pack.filter(empty)).toEqual([]);
    });
  }
});
