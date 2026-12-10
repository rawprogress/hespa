import { describe, expect, it } from "vitest";
import {
  escalationSummary,
  priorityLabel,
  quietBypassSummary,
  quietHoursSummary,
  wirePriority,
} from "./remote";
import type { RemoteNotifyStatus } from "./types";

describe("notification settings rows", () => {
  // Older daemons send only some fields.
  const status: Partial<RemoteNotifyStatus> = {
    quiet_hours: "22:00-07:00",
    timezone: "Europe/Berlin",
    quiet_now: true,
    quiet_hours_mode: "hold",
    urgent_bypasses_quiet_hours: true,
    quiet_hours_bypass: ["permission"],
    held: 2,
    escalation: { enabled: true, after_mins: 15, max_retries: 2 },
    escalating: 1,
  };

  it("summarizes quiet hours, bypasses and escalation", () => {
    expect(quietHoursSummary(status)).toBe(
      "22:00-07:00 (Europe/Berlin) · active now · summary afterwards · 2 held",
    );
    expect(quietBypassSummary(status)).toBe("permission, any urgent");
    expect(escalationSummary(status)).toBe("every 15 min, up to 2× · 1 waiting");
  });

  it("falls back for older daemons and disabled settings", () => {
    expect(quietHoursSummary({ quiet_hours: "22:00-07:00" })).toBe(
      "22:00-07:00 (local time) · summary afterwards",
    );
    expect(quietHoursSummary(null)).toBe("off");
    expect(escalationSummary({ escalation: { enabled: false, after_mins: 5, max_retries: 2 } })).toBe("off");
    expect(escalationSummary({})).toBe("off");
    expect(quietBypassSummary({})).toBe("nothing");
    expect(priorityLabel("default")).toBe("normal");
    expect(priorityLabel("urgent")).toBe("urgent");
    expect(wirePriority("normal")).toBe("default");
    expect(wirePriority("high")).toBe("high");
  });
});
