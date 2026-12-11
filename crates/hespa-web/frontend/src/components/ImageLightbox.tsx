import { useMemo, useState, type CSSProperties } from "react";
import { ChevronLeft, ChevronRight, Download } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";
import { collectTimelineImages, stepLightbox } from "@/lib/timelineImages";

/**
 * Full-size view of a thread image (attachment, tool image or image deliverable). ←/→ and the
 * buttons step through every image of the open thread, wrapping at both ends.
 */
export function ImageLightbox() {
  const { lightbox, setLightbox, timelineItems, activeSessionId } = useHespa();
  const images = useMemo(
    () => (lightbox ? collectTimelineImages(timelineItems, activeSessionId) : []),
    [lightbox, timelineItems, activeSessionId]
  );
  const index = lightbox ? images.findIndex((i) => i.src === lightbox.src) : -1;
  const canStep = index >= 0 && images.length > 1;
  // The image slides in from the side you stepped toward (not on open: the dialog moves).
  const [stepDir, setStepDir] = useState<number | null>(null);
  const step = (by: number) => {
    const next = stepLightbox(images, lightbox, by);
    if (!next) return;
    setStepDir(by);
    setLightbox(next);
  };

  return (
    <Dialog
      open={Boolean(lightbox)}
      onOpenChange={(o) => {
        if (o) return;
        setLightbox(null);
        setStepDir(null);
      }}
    >
      <DialogContent
        className="max-w-4xl"
        onKeyDown={(e) => {
          if (!canStep || e.altKey || e.metaKey || e.ctrlKey) return;
          if (e.key === "ArrowRight") {
            e.preventDefault();
            step(1);
          } else if (e.key === "ArrowLeft") {
            e.preventDefault();
            step(-1);
          }
        }}
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 font-mono text-sm">
            {canStep && (
              <span className="inline-flex rounded border border-border px-1.5 py-0.5 text-2xs tabular-nums text-muted-foreground">
                <RollingNumber value={index + 1} />/{images.length}
              </span>
            )}
            <span className="min-w-0 truncate">{lightbox?.filename || "Preview"}</span>
          </DialogTitle>
        </DialogHeader>
        {lightbox && (
          <div className="relative flex max-h-[70vh] items-center justify-center overflow-auto rounded-lg bg-muted/30 p-2">
            <img
              key={lightbox.src}
              src={lightbox.src}
              alt={lightbox.filename}
              className={cn("max-h-[65vh] max-w-full rounded-md object-contain", stepDir !== null && "hespa-enter-x")}
              style={{ "--enter-x": `${(stepDir ?? 1) * 24}px` } as CSSProperties}
            />
          </div>
        )}
        <DialogFooter className="sm:justify-between">
          <div className="flex items-center gap-1.5">
            {canStep && (
              <>
                <Button variant="outline" size="sm" onClick={() => step(-1)} aria-label="Previous image" data-tip="Previous image" data-tip-kbd="←">
                  <ChevronLeft className="h-3.5 w-3.5" />
                  Previous
                </Button>
                <Button variant="outline" size="sm" onClick={() => step(1)} aria-label="Next image" data-tip="Next image" data-tip-kbd="→">
                  Next
                  <ChevronRight className="h-3.5 w-3.5" />
                </Button>
              </>
            )}
          </div>
          {lightbox && (
            <Button variant="default" size="sm" asChild>
              <a href={lightbox.src} download={lightbox.filename}>
                <Download className="h-3.5 w-3.5" />
                Download
              </a>
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
