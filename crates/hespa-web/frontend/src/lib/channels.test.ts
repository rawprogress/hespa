import { describe, expect, it } from "vitest";
import {
  DELIVER_TO_HELP,
  channelLabel,
  channelStateVariant,
  channelSendSummary,
  channelSummary,
  normalizeChannelStatuses,
  parseSendCommand,
  relativeTime,
} from "./channels";
import type { ChannelStatus } from "./types";

const NOW = new Date("2026-12-10T12:00:00Z");

function status(channel: string, state: string, extra: Partial<ChannelStatus> = {}): ChannelStatus {
  return {
    channel,
    state,
    allowed_chats: 0,
    routes: 0,
    outbound_pending: 0,
    updated_at: NOW.toISOString(),
    ...extra,
  } as ChannelStatus;
}

describe("channels", () => {
  it("labels every channel, including Matrix, Signal and Email", () => {
    expect(channelLabel("matrix")).toBe("Matrix");
    expect(channelLabel("signal")).toBe("Signal");
    expect(channelLabel("email")).toBe("Email");
    expect(channelLabel("irc")).toBe("irc");
  });

  it("normalizes a channel_statuses payload into all six channels in display order", () => {
    const out = normalizeChannelStatuses(
      [
        status("email", "failed", { detail: "IMAP login failed" }),
        status("telegram", "connected", { allowed_chats: 2 }),
        status("telegram", "failed"),
        status("future", "connected"),
      ],
      NOW
    );
    expect(out.map((s) => s.channel)).toEqual([
      "telegram",
      "discord",
      "slack",
      "matrix",
      "signal",
      "email",
      "future",
    ]);
    expect(out[0].state).toBe("connected");
    expect(out[0].allowed_chats).toBe(2);
    expect(out[1].state).toBe("not_configured");
    expect(out[5].detail).toBe("IMAP login failed");
    expect(normalizeChannelStatuses(null, NOW)).toHaveLength(6);
  });

  it("summarizes configured, connected and failing bridges", () => {
    const out = normalizeChannelStatuses(
      [
        status("telegram", "connected"),
        status("matrix", "degraded"),
        status("signal", "failed"),
        status("slack", "starting"),
      ],
      NOW
    );
    expect(channelSummary(out)).toEqual({ configured: 4, connected: 1, attention: 2 });
    expect(channelStateVariant("failed")).toBe("destructive");
    expect(channelStateVariant("not_configured")).toBe("outline");
  });

  it("formats last-inbound times relatively", () => {
    const now = NOW.getTime();
    expect(relativeTime(null, now)).toBe("—");
    expect(relativeTime("garbage", now)).toBe("—");
    expect(relativeTime("2026-12-10T11:59:30Z", now)).toBe("just now");
    expect(relativeTime("2026-12-10T11:45:00Z", now)).toBe("15 min ago");
    expect(relativeTime("2026-12-10T09:00:00Z", now)).toBe("3 h ago");
    expect(relativeTime("2026-12-08T12:00:00Z", now)).toBe("2 d ago");
  });

  it("documents the new deliver_to targets", () => {
    for (const t of ["matrix[:room]", "signal[:number]", "email[:address]"]) {
      expect(DELIVER_TO_HELP).toContain(t);
    }
  });
});

describe("channel send", () => {
  it("parses /send targets and text", () => {
    expect(parseSendCommand("telegram:42 build is green")).toEqual({
      target: "telegram:42",
      text: "build is green",
      file: null,
    });
    expect(parseSendCommand("slack")).toEqual({ target: "slack", text: "", file: null });
    expect(parseSendCommand("slack --file /tmp/report.pdf weekly report")).toEqual({
      target: "slack",
      text: "weekly report",
      file: "/tmp/report.pdf",
    });
    expect(parseSendCommand('telegram:42 --file "/tmp/my report.pdf"')).toEqual({
      target: "telegram:42",
      text: "",
      file: "/tmp/my report.pdf",
    });
    expect(parseSendCommand("pigeon hi")).toBeNull();
    expect(parseSendCommand("")).toBeNull();
  });

  it("summarises reports like the TUI and CLI", () => {
    expect(
      channelSendSummary({ target: "telegram", delivered_to: ["telegram:42", "telegram:77"], files: 1, error: null })
    ).toBe("Sent to telegram:42, telegram:77 (1 file).");
    expect(
      channelSendSummary({ target: "discord", delivered_to: [], files: 0, error: "bridge not running" })
    ).toBe("Not sent to discord: bridge not running");
  });
});
