/* eslint-disable react-refresh/only-export-components -- shadcn/ui exports the variants next to the component */
import * as React from "react";
import { Slot } from "@radix-ui/react-slot";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@/lib/utils";

const buttonVariants = cva(
  "hespa-press inline-flex items-center justify-center gap-1.5 whitespace-nowrap rounded-md text-sm font-medium select-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-45 cursor-pointer shrink-0 [&_svg]:pointer-events-none [&_svg]:shrink-0",
  {
    variants: {
      variant: {
        default: "bg-primary text-primary-foreground shadow-xs hover:bg-primary/88",
        secondary:
          "bg-secondary text-secondary-foreground border border-border shadow-xs hover:bg-accent hover:border-border-strong hover:text-accent-foreground",
        outline:
          "border border-border bg-transparent text-foreground hover:bg-accent hover:border-border-strong hover:text-accent-foreground",
        ghost: "text-muted-foreground hover:bg-accent hover:text-foreground",
        destructive:
          "bg-danger-soft text-destructive border border-destructive/25 hover:bg-destructive hover:border-destructive hover:text-destructive-foreground",
        success:
          "bg-success-soft text-success border border-success/25 hover:bg-success/20",
        signal: "bg-signal text-signal-foreground shadow-xs hover:bg-signal/88",
      },
      size: {
        default: "h-8 px-3",
        sm: "h-7 rounded-md px-2.5 text-xs",
        xs: "h-6 rounded-sm px-2 text-2xs",
        lg: "h-10 rounded-lg px-4 text-sm",
        icon: "h-7 w-7",
        "icon-sm": "h-6 w-6 rounded-sm",
      },
    },
    defaultVariants: {
      variant: "secondary",
      size: "default",
    },
  }
);

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  asChild?: boolean;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, asChild = false, ...props }, ref) => {
    const Comp = asChild ? Slot : "button";
    return (
      <Comp
        className={cn(buttonVariants({ variant, size, className }))}
        ref={ref}
        {...props}
      />
    );
  }
);
Button.displayName = "Button";

export { buttonVariants };
