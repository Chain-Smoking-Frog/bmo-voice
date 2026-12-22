import { SQL } from "bun";

import { settings } from "./settings";

// The voice's own tables as the scripts read and write them (docs/store.md): the voices, the names a voice says
// and the voice node list, in the voice's database at the address the settings name. The service runs the
// migrations that make them; the scripts only read and write rows.

// One voice on the table: its name and its folder, whose `voice.toml` says its engine. `current` is the one that
// speaks where nothing names another; exactly one row carries it.
export interface VoiceRow {
  name: string;
  checkpoint: string;
  current: boolean;
}

// One name a voice says its own way: the spelling, and what a Korean stretch and an English stretch say in its
// place, each empty where that language reads the spelling as it stands. The spelling is matched whatever its case.
export interface VoiceName {
  written: string;
  ko: string;
  en: string;
}

type StoredVoice = Record<string, unknown>;

function voiceRow(row: StoredVoice): VoiceRow {
  return { name: String(row.name), checkpoint: String(row.checkpoint), current: Number(row.current) === 1 };
}

export class VoiceStore {
  constructor(private readonly sql: SQL) {}

  // A voice put on the table unless one of its name is there already, whose row then stands. The columns only a
  // retired voice was spoken with are written empty, and a sentence at a time.
  async seedVoice(row: VoiceRow, at: number): Promise<void> {
    await this.sql`
      INSERT INTO voices (name, checkpoint, reference, cfg, steps, by_sentence, current, set_at)
      VALUES (${row.name}, ${row.checkpoint}, '', 0, 0, 1, ${row.current ? 1 : 0}, ${at})
      ON CONFLICT (name) DO NOTHING
    `;
  }

  // The voice that speaks where nothing names another, or null where no row is current.
  async currentVoice(): Promise<VoiceRow | null> {
    const [row] = await this.sql`SELECT * FROM voices WHERE current = 1 LIMIT 1`;

    return row === undefined ? null : voiceRow(row as StoredVoice);
  }

  // One voice by the name it is known by, whether or not it is the current one.
  async voice(name: string): Promise<VoiceRow | null> {
    const [row] = await this.sql`SELECT * FROM voices WHERE name = ${name}`;

    return row === undefined ? null : voiceRow(row as StoredVoice);
  }

  // Every voice on record.
  async voices(): Promise<VoiceRow[]> {
    return ((await this.sql`SELECT * FROM voices ORDER BY name`) as StoredVoice[]).map(voiceRow);
  }

  // Moving the current mark is one act: the named row becomes the only current one.
  async setCurrentVoice(name: string, at: number): Promise<boolean> {
    return await this.sql.begin(async (tx) => {
      const [row] = await tx`SELECT name FROM voices WHERE name = ${name}`;

      if (row === undefined) {
        return false;
      }

      await tx`UPDATE voices SET current = 0 WHERE current = 1`;
      await tx`UPDATE voices SET current = 1, set_at = ${at} WHERE name = ${name}`;

      return true;
    });
  }

  // How the names a voice says are read aloud.
  async voiceNames(): Promise<VoiceName[]> {
    return (await this.sql`SELECT written::text AS written, ko, en FROM voice_names ORDER BY written`) as VoiceName[];
  }

  // A name's readings written, the row made where the spelling has none.
  async setVoiceName(name: VoiceName, at: number): Promise<void> {
    await this.sql`
      INSERT INTO voice_names (written, ko, en, set_at) VALUES (${name.written}, ${name.ko}, ${name.en}, ${at})
      ON CONFLICT (written) DO UPDATE SET ko = excluded.ko, en = excluded.en, set_at = excluded.set_at
    `;
  }

  // A name taken off the table; false where no row had that spelling.
  async removeVoiceName(written: string): Promise<boolean> {
    return (await this.sql`DELETE FROM voice_names WHERE written = ${written}`).count > 0;
  }

  // The voice node list: the nodes the speech server stands on, in their order.
  async voiceNodes(): Promise<string[]> {
    return ((await this.sql`SELECT name FROM voice_nodes ORDER BY position, name`) as { name: string }[]).map((row) => row.name);
  }

  // A node put last on the list; false where it is already on it.
  async addVoiceNode(name: string, at: number): Promise<boolean> {
    const added = await this.sql`
      INSERT INTO voice_nodes (name, position, added_at)
      SELECT ${name}, COALESCE(MAX(position), 0) + 1, ${at} FROM voice_nodes
      ON CONFLICT (name) DO NOTHING
    `;

    return added.count > 0;
  }

  // A node taken off the list; false where it was not on it.
  async removeVoiceNode(name: string): Promise<boolean> {
    return (await this.sql`DELETE FROM voice_nodes WHERE name = ${name}`).count > 0;
  }
}

let opened: VoiceStore | null = null;

// The address the settings name, as Bun's SQL opens it. A libpq address of a Unix socket (`postgres:///db?host=/dir`)
// is opened by the socket's path, since the URL form alone would be tried over TCP against the local host, where
// the socket's peer authentication does not hold; any other address is handed over as it stands.
export function sqlOptions(database: string): string | Bun.SQL.Options {
  let url: URL;
  try {
    url = new URL(database);
  } catch {
    return database;
  }
  const host = url.searchParams.get("host");
  if (!host || !host.startsWith("/")) return database;
  const options: Bun.SQL.Options = {
    adapter: "postgres",
    path: `${host.replace(/\/$/, "")}/.s.PGSQL.${url.searchParams.get("port") ?? (url.port || "5432")}`,
    database: decodeURIComponent(url.pathname.replace(/^\//, "")) || undefined,
  };
  // Named always: with `USER` unset Bun asks as `postgres`, which peer authentication refuses.
  options.username = url.searchParams.get("user") || decodeURIComponent(url.username) || Bun.spawnSync(["id", "-un"]).stdout.toString().trim();
  if (url.password) options.password = decodeURIComponent(url.password);

  return options;
}

// The store at the address the settings name, opened when first asked, so a command refused for its flags opens
// no connection.
export function store(): VoiceStore {
  opened ??= new VoiceStore(new SQL(sqlOptions(settings().database) as string));

  return opened;
}

// The present moment as the tables keep it, in whole seconds.
export function nowSeconds(): number {
  return Math.floor(Date.now() / 1000);
}
