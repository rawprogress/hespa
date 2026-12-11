import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { cn } from "@/lib/utils";

export const Sheet = DialogPrimitive.Root;
export const SheetTrigger = DialogPrimitive.Trigger;
export const SheetClose = DialogPrimitive.Close;

export const SheetContent = React.forwardRef<
  React.ComponentRef<typeof DialogPrimitive.Content>,
  React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content> & {
    side?: "left" | "right";
    hideClose?: boolean;
  }
>(({ side = "right", className, children, hideClose, ...props }, ref) => (
  <DialogPrimitive.Portal>
    <DialogPrimitive.Overlay className="hespa-overlay fixed inset-0 z-50 bg-[var(--overlay)]" />
    <DialogPrimitive.Content
      ref={ref}
      className={cn(
        "fixed top-0 bottom-0 z-50 flex flex-col overscroll-contain bg-popover text-popover-foreground shadow-lg border-border outline-none pb-[env(safe-area-inset-bottom)]",
        side === "right"
          ? "hespa-sheet-right right-0 w-[min(460px,94vw)] border-l pt-[env(safe-area-inset-top)] pr-[env(safe-area-inset-right)]"
          : "hespa-sheet-left left-0 w-[min(300px,86vw)] border-r pl-[env(safe-area-inset-left)]",
        className
      )}
      {...props}
    >
      {children}
      {!hideClose && (
        <DialogPrimitive.Close
          className="hespa-press absolute right-[calc(0.75rem+env(safe-area-inset-right))] top-[calc(0.75rem+env(safe-area-inset-top))] inline-flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
          aria-label="Close"
        >
          <X className="h-4 w-4" />
        </DialogPrimitive.Close>
      )}
    </DialogPrimitive.Content>
  </DialogPrimitive.Portal>
));
SheetContent.displayName = "SheetContent";

export const SheetTitle = DialogPrimitive.Title;
export const SheetDescription = DialogPrimitive.Description;
