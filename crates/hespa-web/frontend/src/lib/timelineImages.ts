import type { TimelineItem } from "@/lib/types";

/** One image the lightbox can show. */
export interface LightboxImage {
  src: string;
  filename: string;
}

/** URL of a deliverable (tool image, generated image, image deliverable). */
export function deliverableUrl(id: string): string {
  return `/deliverables/${encodeURIComponent(id)}`;
}

/**
 * URL of the image the user attached as `attachments[index]` of message `seq`, served by the
 * daemon's `/attachments` endpoint. Null for messages not stored yet (no positive seq).
 */
export function attachmentUrl(sessionId: string | null, seq: number, index: number): string | null {
  if (!sessionId || !(seq > 0)) return null;
  return `/attachments/${encodeURIComponent(sessionId)}/${seq}/${index}`;
}

/** Last path segment of `path` (an attachment's display name). */
export function baseName(path: string): string {
  return path.split(/[\\/]/).pop() || "image";
}

/**
 * Every image of a thread in transcript order: user image attachments, tool images and image
 * deliverables, without duplicates. The lightbox steps through this list with ←/→.
 */
export function collectTimelineImages(
  items: TimelineItem[],
  sessionId: string | null
): LightboxImage[] {
  const out: LightboxImage[] = [];
  const seen = new Set<string>();
  const push = (src: string | null, filename: string) => {
    if (!src || seen.has(src)) return;
    seen.add(src);
    out.push({ src, filename });
  };
  for (const it of items) {
    if (it.kind === "user") {
      it.attachments.forEach((att, idx) => {
        if (att.kind === "image") push(attachmentUrl(sessionId, it.seq, idx), baseName(att.path));
      });
    } else if (it.kind === "tool" || it.kind === "tool_images") {
      for (const img of it.images ?? []) push(deliverableUrl(img.file.id), img.file.filename);
    } else if (it.kind === "deliverables") {
      for (const f of it.files) if (f.kind === "image") push(deliverableUrl(f.id), f.filename);
    }
  }
  return out;
}

/**
 * The image `step` places away from `current` in `images`, wrapping at both ends. Null when
 * `current` is not in the list or there is nothing to step to.
 */
export function stepLightbox(
  images: LightboxImage[],
  current: LightboxImage | null,
  step: number
): LightboxImage | null {
  if (!current || images.length < 2) return null;
  const idx = images.findIndex((i) => i.src === current.src);
  if (idx < 0) return null;
  return images[(((idx + step) % images.length) + images.length) % images.length];
}
