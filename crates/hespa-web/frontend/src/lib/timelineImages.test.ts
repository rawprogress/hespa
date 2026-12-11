import { describe, expect, it } from "vitest";
import {
  attachmentUrl,
  collectTimelineImages,
  stepLightbox,
} from "@/lib/timelineImages";
import type { DeliverableFile, TimelineItem } from "@/lib/types";

const file = (id: string, filename: string, kind = "image"): DeliverableFile =>
  ({ id, filename, kind, size_bytes: 10 }) as unknown as DeliverableFile;

const items = [
  {
    id: "u-3-a",
    kind: "user",
    seq: 3,
    text: "see sketch",
    attachments: [
      { kind: "file", path: "/w/notes.txt", filename: "notes.txt", media_type: "text/plain", size_bytes: 4 },
      { kind: "image", path: "/w/sketch.png", media_type: "image/png" },
    ],
  },
  { id: "ti-1", kind: "tool_images", images: [{ file: file("img-1", "shot.png"), width: 2, height: 2 }] },
  { id: "d-1", kind: "deliverables", files: [file("doc-1", "report.pdf", "document"), file("img-2", "chart.png")] },
  { id: "ti-2", kind: "tool_images", images: [{ file: file("img-1", "shot.png"), width: 2, height: 2 }] },
] as unknown as TimelineItem[];

describe("collectTimelineImages", () => {
  it("lists attachments, tool images and image deliverables in order without duplicates", () => {
    expect(collectTimelineImages(items, "s 1")).toEqual([
      { src: "/attachments/s%201/3/1", filename: "sketch.png" },
      { src: "/deliverables/img-1", filename: "shot.png" },
      { src: "/deliverables/img-2", filename: "chart.png" },
    ]);
  });

  it("skips attachments it cannot address yet", () => {
    expect(attachmentUrl(null, 3, 0)).toBeNull();
    expect(attachmentUrl("s", 0, 0)).toBeNull();
    expect(collectTimelineImages(items, null).map((i) => i.filename)).toEqual(["shot.png", "chart.png"]);
  });
});

describe("stepLightbox", () => {
  const list = collectTimelineImages(items, "s");
  it("steps forward and back with wrap-around", () => {
    expect(stepLightbox(list, list[0], 1)?.filename).toBe("shot.png");
    expect(stepLightbox(list, list[2], 1)?.filename).toBe("sketch.png");
    expect(stepLightbox(list, list[0], -1)?.filename).toBe("chart.png");
  });
  it("returns null for unknown images or single-image threads", () => {
    expect(stepLightbox(list, { src: "/x", filename: "x" }, 1)).toBeNull();
    expect(stepLightbox(list.slice(0, 1), list[0], 1)).toBeNull();
    expect(stepLightbox(list, null, 1)).toBeNull();
  });
});
