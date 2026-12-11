// Pointer drag for board cards (Kanban): the card lifts into a floating ghost (slight tilt,
// deeper shadow), columns light up under it, and on drop the card and its siblings glide to
// their new places (FLIP). Mouse and pen only; touch keeps scrolling the board and moving a
// card stays available from its detail dialog.

import { useCallback, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";
import { flipList, measureList, motionToken, prefersReducedMotion } from "@/lib/motion";

const DRAG_START_PX = 5;

export interface BoardDrag {
  /** Column id under the dragged card. */
  dropTarget: string | null;
  /** Id of the card being dragged. */
  draggingId: string | null;
  onCardPointerDown: (e: ReactPointerEvent<HTMLElement>, id: string, column: string) => void;
  /** True right after a drag ended (swallow the click that follows the pointerup). */
  consumeClick: () => boolean;
  /** Call after the move was applied (the card renders in its new column). */
  settle: () => void;
}

export function useBoardDrag(
  boardRef: RefObject<HTMLElement | null>,
  onDrop: (id: string, column: string) => void
): BoardDrag {
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const clickBlocked = useRef(false);
  const pendingFlip = useRef<Map<string, DOMRect> | null>(null);
  const onDropRef = useRef(onDrop);
  useLayoutEffect(() => {
    onDropRef.current = onDrop;
  });

  const settle = useCallback(() => {
    const board = boardRef.current;
    const before = pendingFlip.current;
    pendingFlip.current = null;
    if (board && before) flipList(board, before);
  }, [boardRef]);

  const onCardPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLElement>, id: string, column: string) => {
      if (e.button !== 0 || e.pointerType === "touch") return;
      if ((e.target as HTMLElement).closest("button, a, input, select, textarea")) return;
      const card = e.currentTarget;
      const pointerId = e.pointerId;
      const startX = e.clientX;
      const startY = e.clientY;
      let ghost: HTMLElement | null = null;
      let origin: DOMRect | null = null;
      let target: string | null = null;

      const columnAt = (x: number, y: number): string | null => {
        for (const el of document.elementsFromPoint(x, y)) {
          const col = (el as HTMLElement).closest<HTMLElement>("[data-board-drop]");
          if (col) return col.dataset.boardDrop ?? null;
        }
        return null;
      };

      const move = (ev: PointerEvent) => {
        if (ev.pointerId !== pointerId) return;
        const dx = ev.clientX - startX;
        const dy = ev.clientY - startY;
        if (!ghost) {
          if (Math.hypot(dx, dy) < DRAG_START_PX) return;
          origin = card.getBoundingClientRect();
          ghost = card.cloneNode(true) as HTMLElement;
          ghost.removeAttribute("data-flip-key");
          ghost.setAttribute("aria-hidden", "true");
          ghost.classList.add("hespa-drag-ghost");
          Object.assign(ghost.style, {
            position: "fixed",
            left: `${origin.left}px`,
            top: `${origin.top}px`,
            width: `${origin.width}px`,
            height: `${origin.height}px`,
            margin: "0",
            zIndex: "70",
            pointerEvents: "none",
          });
          document.body.appendChild(ghost);
          document.body.style.cursor = "grabbing";
          document.body.style.userSelect = "none";
          setDraggingId(id);
        }
        const tilt = prefersReducedMotion() ? 0 : Math.max(-3, Math.min(3, dx / 60));
        ghost.style.transform = `translate(${dx}px, ${dy}px) rotate(${tilt}deg) scale(1.03)`;
        const next = columnAt(ev.clientX, ev.clientY);
        if (next !== target) {
          target = next;
          setDropTarget(next);
        }
      };

      const end = (ev: PointerEvent) => {
        if (ev.pointerId !== pointerId) return;
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", end);
        window.removeEventListener("pointercancel", end);
        if (!ghost || !origin) return;
        const dropRect = ghost.getBoundingClientRect();
        const ghostEl = ghost;
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
        clickBlocked.current = true;
        window.setTimeout(() => {
          clickBlocked.current = false;
        }, 0);
        setDropTarget(null);
        setDraggingId(null);
        const to = ev.type === "pointercancel" ? null : target;
        const board = boardRef.current;
        if (to && to !== column && board) {
          // Siblings from their old boxes, the card from where it was dropped.
          const before = measureList(board);
          before.set(id, dropRect);
          pendingFlip.current = before;
          ghostEl.remove();
          onDropRef.current(id, to);
          return;
        }
        // Dropped back (or nowhere): the ghost springs home, then hands over to the card.
        if (prefersReducedMotion() || typeof ghostEl.animate !== "function") {
          ghostEl.remove();
          return;
        }
        const anim = ghostEl.animate(
          [{ transform: ghostEl.style.transform }, { transform: "translate(0, 0) rotate(0deg) scale(1)" }],
          { duration: 380, easing: motionToken("--spring") }
        );
        anim.onfinish = () => ghostEl.remove();
        anim.oncancel = () => ghostEl.remove();
      };

      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", end);
      window.addEventListener("pointercancel", end);
    },
    [boardRef]
  );

  const consumeClick = useCallback(() => clickBlocked.current, []);

  return { dropTarget, draggingId, onCardPointerDown, consumeClick, settle };
}
