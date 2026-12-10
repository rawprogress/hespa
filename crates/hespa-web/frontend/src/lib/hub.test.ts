import { describe, expect, it } from "vitest";
import { bridgeConflicts, bridgeLabel, hubAddress, parseHubTarget, upsertRequest } from "./hub";
import type { BridgeClaim, HubRequest } from "./types";

const req = (id: string, status: HubRequest["status"]): HubRequest => ({
  correlation_id: id,
  host: "mini",
  bot: "coder",
  text: "hi",
  status,
  delivered: false,
  created_at: "2026-12-10T10:00:00Z",
  updated_at: "2026-12-10T10:00:00Z",
});

const claim = (host: string, state: BridgeClaim["state"], owner?: string): BridgeClaim => ({
  channel: "telegram",
  fingerprint: "3f9a1c0d7e2b4a61",
  host,
  state,
  owner: owner ?? null,
  since: "2026-12-10T10:00:00Z",
});

describe("hub addresses", () => {
  it("parses bot@host and rejects plain names", () => {
    expect(parseHubTarget("@coder@mini")).toEqual({ bot: "coder", host: "mini" });
    expect(parseHubTarget("coder@build-01.tailnet:")).toEqual({
      bot: "coder",
      host: "build-01.tailnet",
    });
    for (const raw of ["coder", "@coder", "coder@", "@mini", "a b@mini", "coder@mi ni", ""]) {
      expect(parseHubTarget(raw)).toBeNull();
    }
  });

  it("routes composer messages only to registered hosts", () => {
    expect(hubAddress("@coder@Mini  run it ", ["mini"])).toEqual({
      target: { bot: "coder", host: "Mini" },
      body: "run it",
    });
    expect(hubAddress("@coder@other run it", ["mini"])).toBeNull();
    expect(hubAddress("@coder@mini", ["mini"])).toBeNull();
    expect(hubAddress("write to me@mini", ["mini"])).toBeNull();
  });
});

describe("hub state helpers", () => {
  it("upserts requests newest first", () => {
    const list = upsertRequest([req("a", "queued"), req("b", "done")], req("a", "done"));
    expect(list.map((r) => `${r.correlation_id}:${r.status}`)).toEqual(["a:done", "b:done"]);
  });

  it("flags one bot token running on two hosts", () => {
    expect(bridgeConflicts([claim("a", "running"), claim("b", "standby", "a")])).toEqual([]);
    expect(bridgeConflicts([claim("a", "running"), claim("b", "running")])).toHaveLength(2);
    expect(bridgeLabel(claim("b", "standby", "a"))).toBe("telegram 3f9a1c0d on b: standby (a runs it)");
  });
});
