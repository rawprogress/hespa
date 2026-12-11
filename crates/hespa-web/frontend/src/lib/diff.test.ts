import { describe, expect, it } from "vitest";
import { diffHeading, diffStats, parseUnifiedDiff, patchFingerprint, toolFileDiffs } from "@/lib/diff";
import { highlightLine, languageFor } from "@/lib/highlight";

const kinds = (lines: { kind: string }[]) => lines.map((l) => l.kind);

describe("toolFileDiffs", () => {
  it("renders Edit, MultiEdit, Write, Gemini and Codex file changes as diffs", () => {
    const edit = toolFileDiffs("Edit", { file_path: "a.rs", old_string: "x\ny", new_string: "x\nz" });
    expect(edit).toHaveLength(1);
    expect(kinds(edit[0].lines)).toEqual(["ctx", "del", "add"]);
    expect(diffHeading(edit[0])).toBe("a.rs");

    const multi = toolFileDiffs("MultiEdit", {
      file_path: "b.rs",
      edits: [
        { old_string: "a", new_string: "b" },
        { old_string: "c", new_string: "d" },
      ],
    });
    expect(multi.map(diffHeading)).toEqual(["b.rs · edit 1/2", "b.rs · edit 2/2"]);

    const created = toolFileDiffs("Write", { file_path: "c.txt", content: "one\ntwo\n" }, "File created successfully at: c.txt");
    expect(created[0].label).toBe("new file");
    expect(created[0].lines).toHaveLength(2);
    const overwritten = toolFileDiffs("Write", { file_path: "c.txt", content: "x" }, "The file c.txt has been updated.");
    expect(overwritten[0].label).toBe("overwrite");
    expect(toolFileDiffs("Write", { file_path: "c.txt", content: "x" }, null)[0].label).toBe("write");

    expect(toolFileDiffs("replace", { file_path: "d.py", old_string: "a", new_string: "b" })).toHaveLength(1);
    expect(toolFileDiffs("write_file", { file_path: "e.py", content: "print(1)" })[0].lines).toHaveLength(1);

    const codex = toolFileDiffs("file_change", {
      changes: [
        { path: "src/lib.rs", kind: "update", diff: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-fn b() {}\n+fn c() {}\n" },
        { path: "new.txt", kind: { type: "add" }, diff: "hi\n" },
        { path: "old.txt", kind: "delete" },
      ],
    });
    expect(codex).toHaveLength(3);
    expect(kinds(codex[0].lines)).toEqual(["hunk", "ctx", "del", "add"]);
    expect(codex[0].lines[3].text).toBe("fn c() {}");
    expect(diffHeading(codex[1])).toBe("new.txt · new file");
    expect(codex[2].label).toBe("deleted");
    expect(diffStats(codex)).toEqual({ add: 2, del: 1 });

    expect(toolFileDiffs("Bash", { command: "ls" })).toEqual([]);
    expect(toolFileDiffs("file_change", {})).toEqual([]);
  });

  it("treats text without diff markup as added content", () => {
    expect(kinds(parseUnifiedDiff("a\nb\n"))).toEqual(["add", "add"]);
  });
});

describe("patchFingerprint", () => {
  it("is FNV-1a 64 over UTF-8 bytes (matches hespa-proto)", () => {
    expect(patchFingerprint("")).toBe("cbf29ce484222325");
    expect(patchFingerprint("a")).toBe("af63dc4c8601ec8c");
    expect(patchFingerprint("ä")).not.toBe(patchFingerprint("a"));
  });
});

describe("highlightLine", () => {
  it("marks keywords, strings, comments and numbers", () => {
    const state = { inBlockComment: false };
    const tokens = highlightLine('let x = "hi"; // note 42', languageFor("main.rs"), state);
    expect(tokens.filter((t) => t.cls).map((t) => [t.cls, t.text])).toEqual([
      ["k", "let"],
      ["s", '"hi"'],
      ["c", "// note 42"],
    ]);
    expect(highlightLine("x = 42", languageFor("a.py"), state).find((t) => t.cls === "n")?.text).toBe("42");
  });

  it("carries block comments across lines and skips unknown languages", () => {
    const state = { inBlockComment: false };
    highlightLine("/* start", "js", state);
    expect(state.inBlockComment).toBe(true);
    expect(highlightLine("still */ const", "js", state).map((t) => t.cls)).toEqual(["c", undefined, "k"]);
    expect(highlightLine("let", languageFor("notes.txt"), state)).toEqual([{ text: "let" }]);
  });
});
