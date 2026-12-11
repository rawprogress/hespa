import { describe, expect, it } from "vitest";
import { matchShortcut } from "./shortcuts";

const key = (over: Partial<KeyboardEvent>) => ({
  key: "",
  code: "",
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  ...over,
});

describe("shortcuts", () => {
  it("maps ⌘/Ctrl combinations", () => {
    expect(matchShortcut(key({ metaKey: true, key: "k" }), false)).toEqual({ type: "palette" });
    expect(matchShortcut(key({ ctrlKey: true, key: "/", code: "Slash" }), true)).toEqual({
      type: "help",
    });
    expect(matchShortcut(key({ metaKey: true, key: ".", code: "Period" }), true)).toEqual({
      type: "interrupt",
    });
    expect(matchShortcut(key({ metaKey: true, key: "n", code: "KeyN" }), false)).toEqual({
      type: "new_thread",
    });
    expect(matchShortcut(key({ ctrlKey: true, key: "3", code: "Digit3" }), false)).toEqual({
      type: "bot",
      index: 2,
    });
    expect(matchShortcut(key({ metaKey: true, shiftKey: true, key: "k" }), false)).toBeNull();
  });

  it("toggles the edge panels with ⌘B / ⌘I and the bracket keys", () => {
    expect(matchShortcut(key({ metaKey: true, key: "b", code: "KeyB" }), true)).toEqual({
      type: "panel",
      side: "left",
    });
    expect(matchShortcut(key({ ctrlKey: true, key: "[", code: "BracketLeft" }), false)).toEqual({
      type: "panel",
      side: "left",
    });
    expect(matchShortcut(key({ metaKey: true, key: "i", code: "KeyI" }), true)).toEqual({
      type: "panel",
      side: "right",
    });
    expect(matchShortcut(key({ metaKey: true, key: "]", code: "BracketRight" }), false)).toEqual({
      type: "panel",
      side: "right",
    });
    // Without the modifier the letters are plain typing.
    expect(matchShortcut(key({ key: "b", code: "KeyB" }), false)).toBeNull();
  });

  it("uses Alt fallbacks only outside text fields", () => {
    expect(matchShortcut(key({ altKey: true, key: "¡", code: "Digit1" }), false)).toEqual({
      type: "bot",
      index: 0,
    });
    expect(matchShortcut(key({ altKey: true, key: "~", code: "KeyN" }), false)).toEqual({
      type: "new_thread",
    });
    // Option/AltGr + digit types characters (e.g. brackets) in the composer.
    expect(matchShortcut(key({ altKey: true, key: "[", code: "Digit5" }), true)).toBeNull();
    expect(
      matchShortcut(key({ altKey: true, ctrlKey: true, key: "{", code: "Digit7" }), true)
    ).toBeNull();
  });
});
