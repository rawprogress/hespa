import { describe, expect, it } from "vitest";
import {
  DEFAULT_PERMISSION_MODE,
  PERMISSION_MODES,
  endpointReadiness,
  engineReadiness,
  freeBotName,
  fixCommand,
  readinessMessage,
} from "./readiness";
import type { EngineAvailability, EngineKind } from "./types";

const avail = (engine: EngineKind, available: boolean, logged_in: boolean): EngineAvailability => ({
  engine,
  available,
  logged_in,
  version: null,
  models: [],
});

describe("engine readiness", () => {
  const engines = [
    avail("claude_code", true, true),
    avail("codex", true, false),
    avail("antigravity", false, false),
    {
      ...avail("acp", true, true),
      acp_presets: [
        { name: "opencode", display_name: "OpenCode", command: "opencode", args: ["acp"], available: false },
        { name: "goose", display_name: "Goose", command: "goose", args: ["acp"], available: true },
      ],
    },
  ];

  it("maps availability to readiness", () => {
    expect(engineReadiness(engines, "claude_code")).toBe("ready");
    expect(engineReadiness(engines, "codex")).toBe("sign_in");
    expect(engineReadiness(engines, "antigravity")).toBe("missing");
    expect(engineReadiness(engines, "gemini")).toBe("unknown");
    expect(engineReadiness(engines, "acp", "goose")).toBe("ready");
    expect(engineReadiness(engines, "acp", "my-agent --acp")).toBe("unknown");
    expect(endpointReadiness(engines)).toBe("missing");
    expect(endpointReadiness([])).toBe("unknown");
  });

  it("names the fix", () => {
    expect(fixCommand("codex", "sign_in")).toBe("codex login");
    expect(fixCommand("codex", "missing")).toBe("npm install -g @openai/codex");
    expect(fixCommand("antigravity", "sign_in")).toBeNull();
    expect(readinessMessage("Codex CLI", "missing", "npm install -g @openai/codex")).toBe(
      "Codex CLI is not installed, so a bot on it cannot run. Install it: `npm install -g @openai/codex`"
    );
    expect(readinessMessage("Codex CLI", "ready", null)).toBeNull();
  });
});

describe("permission modes", () => {
  it("describe every mode in one sentence and keep bypass the default", () => {
    expect(PERMISSION_MODES.map((m) => m.value).sort()).toEqual(
      ["acceptEdits", "auto", "bypassPermissions", "dontAsk", "manual", "plan"].sort()
    );
    for (const m of PERMISSION_MODES) expect(m.description.endsWith(".")).toBe(true);
    expect(DEFAULT_PERMISSION_MODE).toBe("bypassPermissions");
  });
});

describe("freeBotName", () => {
  it("keeps the base name until a bot has it", () => {
    expect(freeBotName("main", [])).toBe("main");
    expect(freeBotName("main", ["Main", "main-2"])).toBe("main-3");
  });
});
