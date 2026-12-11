import { describe, expect, it } from "vitest";
import {
  botEndpoint,
  capabilityHint,
  endpointCreateSpec,
  endpointHost,
  endpointKeyLabel,
  filterModels,
  normalizeBaseUrl,
} from "./endpoint";
import type { Bot, EndpointModelInfo } from "./types";

const model = (over: Partial<EndpointModelInfo>): EndpointModelInfo => ({
  id: "m",
  offline: false,
  ...over,
});

describe("endpoint bots", () => {
  it("normalizes base URLs like the daemon", () => {
    expect(normalizeBaseUrl(" https://api.venice.ai/api/v1/ ")).toEqual({
      url: "https://api.venice.ai/api/v1",
    });
    expect(normalizeBaseUrl("http://localhost:11434/v1/models")).toEqual({
      url: "http://localhost:11434/v1",
    });
    expect(normalizeBaseUrl("localhost:1234")).toHaveProperty("error");
    expect(normalizeBaseUrl("")).toHaveProperty("error");
    expect(endpointHost("https://api.venice.ai/api/v1")).toBe("api.venice.ai");
  });

  it("describes capabilities and filters by every term", () => {
    const models = [
      model({ id: "qwen3-coder", name: "Qwen3 Coder", context_length: 262144, supports_tools: true }),
      model({ id: "chat-only", supports_tools: false }),
    ];
    expect(capabilityHint(models[0])).toBe("262k ctx · tools");
    expect(capabilityHint(models[1])).toBe("no tool calling");
    expect(filterModels(models, "QWEN coder").map((m) => m.id)).toEqual(["qwen3-coder"]);
    expect(filterModels(models, "")).toHaveLength(2);
  });

  it("recognizes endpoint bots and masks key sources", () => {
    const spec = endpointCreateSpec({
      name: "v",
      workspacePath: "/w",
      baseUrl: "https://x/v1",
      model: " m1 ",
      permissions: "bypassPermissions",
    });
    expect(spec.model).toBe("m1");
    const bot = { ...spec, acp: spec.acp } as unknown as Bot;
    expect(botEndpoint(bot)).toEqual({ baseUrl: "https://x/v1", apiKeyEnv: "" });
    expect(botEndpoint({ ...bot, acp: { preset: "goose" } } as Bot)).toBeNull();
    expect(endpointKeyLabel("")).toBe("none");
    expect(endpointKeyLabel("HESPA_BOT_KEY_ABC")).toBe("stored (••••••••)");
    expect(endpointKeyLabel("VENICE_API_KEY")).toBe("$VENICE_API_KEY");
  });
});
