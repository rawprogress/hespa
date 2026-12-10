import { describe, expect, it } from "vitest";
import { identityKey, parseIdentities, parseIdentity } from "./identity";

describe("identity parsing", () => {
  it("accepts channel:id with short forms", () => {
    expect(parseIdentity(" tg:123 ")).toEqual({ channel: "telegram", external_id: "123" });
    expect(parseIdentity("dc:42")).toEqual({ channel: "discord", external_id: "42" });
    const slack = parseIdentity("slack:U0123");
    expect(typeof slack === "string" ? slack : identityKey(slack)).toBe("slack:U0123");
  });

  it("rejects unknown channels and bad ids", () => {
    expect(typeof parseIdentity("matrix:@a")).toBe("string");
    expect(typeof parseIdentity("telegram:")).toBe("string");
    expect(typeof parseIdentity("telegram 1")).toBe("string");
    expect(typeof parseIdentities("tg:1 irc:2")).toBe("string");
    expect(parseIdentities("tg:1, slack:U2")).toHaveLength(2);
  });
});
