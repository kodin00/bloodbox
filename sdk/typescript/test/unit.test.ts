// Needs no bloodbox server. `npm run test:unit` runs only these.
import assert from "node:assert/strict";
import http, { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { test } from "node:test";

import { Bloodbox, BloodboxError } from "../src/index.js";

const SANDBOX = { id: "s1", name: "demo", state: "running", reason: "", expires_at: "" };

type Answer = [status: number, content: unknown];

/** Gives prepared answers, the last one again and again, and remembers what was asked. */
async function withStub(answers: Answer[], use: (server: Bloodbox, asked: string[], bodies: string[]) => Promise<void>): Promise<void> {
  const asked: string[] = [];
  const bodies: string[] = [];
  const stub = createServer(async (request, response) => {
    const parts: Buffer[] = [];
    for await (const part of request) parts.push(part as Buffer);
    asked.push(`${request.method} ${request.url}`);
    bodies.push(Buffer.concat(parts).toString("latin1"));
    const [status, content] = (answers.length > 1 ? answers.shift() : answers[0]) as Answer;
    response.writeHead(status, { Location: "/elsewhere" }).end(typeof content === "string" ? content : JSON.stringify(content));
  });
  await new Promise<void>((done) => stub.listen(0, "127.0.0.1", done));
  try {
    const url = `http://127.0.0.1:${(stub.address() as AddressInfo).port}//`;
    await use(new Bloodbox({ url, apiKey: "key" }), asked, bodies);
  } finally {
    stub.close();
  }
}

test("the key never travels in the clear", () => {
  const refused = [
    "http://10.0.0.1",
    "http://localhost.example.com",
    "http://127.0.0.1.example.com",
    "http://localhost@example.com",
    "ftp://localhost",
    "localhost:8080",
  ];
  for (const url of refused) assert.throws(() => new Bloodbox({ url, apiKey: "key" }), /https:\/\//, url);
  for (const url of ["https://example.com", "http://localhost:8080", "http://127.0.0.1:8080", "http://[::1]:8080"]) {
    assert.ok(new Bloodbox({ url, apiKey: "key" }), url);
  }
});

test("a key is needed", () => {
  const before = process.env["BLOODBOX_API_KEY"];
  delete process.env["BLOODBOX_API_KEY"];
  try {
    assert.throws(() => new Bloodbox(), /BLOODBOX_API_KEY/);
  } finally {
    if (before !== undefined) process.env["BLOODBOX_API_KEY"] = before;
  }
});

test("an empty URL means the default", async (context) => {
  const before = process.env["BLOODBOX_URL"];
  const asked: string[] = [];
  context.mock.method(http, "request", (url: URL) => {
    asked.push(url.href);
    throw new Error("not sent");
  });
  process.env["BLOODBOX_URL"] = "";
  try {
    for (const connection of [{ apiKey: "key" }, { url: "", apiKey: "key" }]) {
      await assert.rejects(new Bloodbox(connection).list(), /not sent/);
    }
  } finally {
    if (before === undefined) delete process.env["BLOODBOX_URL"];
    else process.env["BLOODBOX_URL"] = before;
  }
  assert.deepEqual(asked, Array(2).fill("http://127.0.0.1:8080/v1/sandboxes"));
});

test("no kind of redirect is followed", async () => {
  for (const status of [301, 302, 303, 307, 308]) {
    await withStub([[status, ""]], async (server, asked) => {
      await assert.rejects(server.list(), { name: "BloodboxError", status, code: "unknown" });
      assert.deepEqual(asked, ["GET /v1/sandboxes"]);
    });
  }
});

test("refusals become errors with the server's code", async () => {
  const cases: [number, unknown, string, string][] = [
    [409, { code: "paused", message: "it is paused" }, "paused", "it is paused"],
    // Something in between answered, such as a proxy.
    [502, "<html>Bad Gateway</html>", "unknown", "the server answered 502"],
    [500, "", "unknown", "the server answered 500"],
    [500, ["code"], "unknown", "the server answered 500"],
    [500, null, "unknown", "the server answered 500"],
  ];
  for (const [status, content, code, message] of cases) {
    await withStub([[status, content]], async (server) => {
      await assert.rejects(server.list(), (error) => {
        assert.ok(error instanceof BloodboxError);
        assert.deepEqual([error.status, error.code, error.message], [status, code, message]);
        return true;
      });
    });
  }
});

test("IDs and paths are encoded", async () => {
  await withStub([[200, { ...SANDBOX, id: "a/b?c#d" }], [200, ""]], async (server, asked, bodies) => {
    const sandbox = await server.get("a/b?c#d");
    await sandbox.read("/work/a b&c=é?#%2F+");
    await sandbox.write("/work/x", new Uint8Array([0, 255]));
    await server.deleteSnapshot("../sandboxes/s1");
    assert.deepEqual(asked, [
      "GET /v1/sandboxes/a%2Fb%3Fc%23d",
      "GET /v1/sandboxes/a%2Fb%3Fc%23d/files?path=%2Fwork%2Fa%20b%26c%3D%C3%A9%3F%23%252F%2B",
      "PUT /v1/sandboxes/a%2Fb%3Fc%23d/files?path=%2Fwork%2Fx",
      "DELETE /v1/snapshots/..%2Fsandboxes%2Fs1",
    ]);
    assert.equal(bodies[2], "\x00\xff");
  });
});

test("only what was chosen is sent", async () => {
  await withStub([[200, SANDBOX]], async (server, _, bodies) => {
    const sandbox = await server.create();
    await server.create({ internet: false, timeout_minutes: 0, allow_hosts: [] });
    await sandbox.resume();
    await sandbox.resume(5);
    assert.deepEqual(bodies.map((body) => JSON.parse(body)), [
      {},
      { internet: false, timeout_minutes: 0, allow_hosts: [] },
      {},
      { timeout_minutes: 5 },
    ]);
  });
});

test("following a program reads all of its output", async () => {
  const part = (output: string, next_offset: number, running: boolean): Answer => [200, { id: 1, output, next_offset, running }];
  // No output yet doesn't mean that it ended, and the end can come with output that isn't the last.
  const answers: Answer[] = [[200, SANDBOX], part("a", 1, true), part("", 1, true), part("b", 2, false), part("", 2, false)];
  await withStub(answers, async (server, asked) => {
    const sandbox = await server.get("s1");
    const seen: string[] = [];
    for await (const output of sandbox.follow(1)) seen.push(output);
    assert.deepEqual(seen, ["a", "b"]);
    assert.deepEqual(asked.slice(1).map((one) => /offset=(\d+)/.exec(one)?.[1]), ["0", "1", "1", "2"]);
  });
});
