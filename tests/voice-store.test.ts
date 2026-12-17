// The user the scripts open the store's Unix socket as (docs/store.md): the one the address names, or the system
// account this process runs under.

import { expect, test } from "bun:test";

import { sqlOptions } from "../scripts/lib/store";

function socketUser(address: string): string | undefined {
  return (sqlOptions(address) as { username?: string }).username;
}

test("the address's own user is kept", () => {
  expect(socketUser("postgres://tester@localhost/bmo_voice?host=/var/run/postgresql")).toBe("tester");
  expect(socketUser("postgres:///bmo_voice?host=/var/run/postgresql&user=tester")).toBe("tester");
});

test("an address naming no user is opened as the system account", () => {
  const account = Bun.spawnSync(["id", "-un"]).stdout.toString().trim();

  expect(socketUser("postgres:///bmo_voice?host=/var/run/postgresql")).toBe(account);
});
