import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { SHEET_QUERY, useDragDismiss, useMediaQuery } from "@/lib/dragDismiss";
import { cn } from "@/lib/utils";

export const Dialog = DialogPrimitive.Root;
export const DialogTrigger = DialogPrimitive.Trigger;
export const DialogPortal = DialogPrimitive.Portal;
export const DialogClose = DialogPrimitive.Close;

export const DialogOverlay = React.forwardRef<
  React.ComponentRef<typeof DialogPrimitive.Overlay>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Overlay>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Overlay
    ref={ref}
    className={cn("hespa-overlay fixed inset-0 z-50 bg-[var(--overlay)]", className)}
    {...props}
  />
));
DialogOverlay.displayName = "DialogOverlay";

/**
 * Centered dialog on desktop; on phones (below `sm`) a bottom sheet with a grab handle,
 * so the primary actions sit within thumb reach. `sheet={false}` keeps the floating card
 * on phones too (e.g. the command palette, which anchors near the top instead).
 */
export const DialogContent = React.forwardRef<
  React.ComponentRef<typeof DialogPrimitive.Content>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content> & {
    hideClose?: boolean;
    sheet?: boolean;
  }
>(({ className, children, hideClose, sheet = true, ...props }, ref) => {
  const [node, setNode] = React.useState<HTMLDivElement | null>(null);
  const closeRef = React.useRef<HTMLButtonElement | null>(null);
  const setRef = (el: HTMLDivElement | null) => {
    setNode(el);
    if (typeof ref === "function") ref(el);
    else if (ref) ref.current = el;
  };
  const phone = useMediaQuery(SHEET_QUERY);
  // On phones the bottom sheet can be dragged down to dismiss it.
  useDragDismiss(node, {
    direction: "y",
    enabled: sheet && phone,
    onDismiss: () => closeRef.current?.click(),
  });
  return (
    <DialogPortal>
      <DialogOverlay />
      <DialogPrimitive.Content
        ref={setRef}
        className={cn(
          "hespa-dialog fixed left-1/2 top-1/2 z-50 grid w-[calc(100vw-32px)] max-w-lg -translate-x-1/2 -translate-y-1/2 gap-4 overflow-y-auto overscroll-contain rounded-2xl border border-border bg-popover p-5 text-popover-foreground shadow-lg outline-none max-h-[86dvh] sm:p-6",
          sheet &&
            "hespa-dialog-sheet max-sm:inset-x-0 max-sm:top-auto max-sm:bottom-0 max-sm:w-full max-sm:max-w-none max-sm:translate-x-0 max-sm:translate-y-0 max-sm:max-h-[92dvh] max-sm:rounded-b-none max-sm:border-x-0 max-sm:border-b-0 max-sm:pt-7 max-sm:pb-[max(1.25rem,env(safe-area-inset-bottom))] max-sm:pl-[max(1.25rem,env(safe-area-inset-left))] max-sm:pr-[max(1.25rem,env(safe-area-inset-right))]",
          className
        )}
        {...props}
      >
        {sheet && (
          <span
            aria-hidden
            className="pointer-events-none absolute left-1/2 top-2.5 h-1 w-9 -translate-x-1/2 rounded-full bg-border-strong sm:hidden"
          />
        )}
        {children}
        {hideClose ? (
          // Target for the drag-to-dismiss gesture when the dialog shows no close button.
          <DialogPrimitive.Close ref={closeRef} tabIndex={-1} aria-hidden className="sr-only" />
        ) : (
          <DialogPrimitive.Close
            ref={closeRef}
            className="hespa-press absolute right-3 top-3 inline-flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer max-sm:top-4 sm:h-7 sm:w-7"
            aria-label="Close"
          >
            <X className="h-4 w-4" />
          </DialogPrimitive.Close>
        )}
      </DialogPrimitive.Content>
    </DialogPortal>
  );
});
DialogContent.displayName = "DialogContent";

export function DialogHeader({ className, ...props }: React.HTMLAttributes<HTMLDivElement>) {
  return <div className={cn("flex flex-col gap-1.5 pr-8", className)} {...props} />;
}

export function DialogFooter({ className, ...props }: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn(
        "mt-1 flex flex-wrap items-center justify-end gap-2 border-t border-border pt-4 max-sm:[&>button]:min-h-10 max-sm:[&>button]:flex-1",
        className
      )}
      {...props}
    />
  );
}

export const DialogTitle = React.forwardRef<
  React.ComponentRef<typeof DialogPrimitive.Title>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Title>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Title
    ref={ref}
    className={cn("text-lg font-semibold tracking-[-0.011em] text-foreground", className)}
    {...props}
  />
));
DialogTitle.displayName = "DialogTitle";

export const DialogDescription = React.forwardRef<
  React.ComponentRef<typeof DialogPrimitive.Description>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Description>
>(({ className, ...props }, ref) => (
  <DialogPrimitive.Description
    ref={ref}
    className={cn("text-sm text-muted-foreground text-pretty", className)}
    {...props}
  />
));
DialogDescription.displayName = "DialogDescription";
