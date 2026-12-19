import * as React from "react";
import { cva, type VariantProps } from "class-variance-authority";
import { Slot } from "radix-ui";

import { cn } from "@/lib/utils";

const badgeVariants = cva(
  "inline-flex w-fit shrink-0 items-center justify-center gap-1 overflow-hidden whitespace-nowrap rounded-full border border-transparent px-2.5 py-0.5 text-xs font-semibold tabular-nums transition-colors [&>svg]:pointer-events-none [&>svg]:size-3",
  {
    variants: {
      tone: {
        neutral: "bg-[var(--scry-chip)] text-[var(--scry-text3)]",
        // State pills: flat tints with dark text of the same hue.
        positive: "bg-[var(--scry-success-bg)] text-[var(--scry-success-text)]",
        warning: "bg-[var(--scry-warning-bg)] text-[var(--scry-warning-text)]",
        negative: "bg-[var(--scry-danger-bg)] text-[var(--scry-danger-text)]",
        info: "bg-[var(--scry-info-bg)] text-[var(--scry-info-text)]",
        accent: "bg-primary text-primary-foreground",
        outline: "border-border text-foreground",
      },
    },
    defaultVariants: {
      tone: "neutral",
    },
  },
);

function Badge({
  className,
  tone,
  asChild = false,
  ...props
}: React.ComponentProps<"span"> &
  VariantProps<typeof badgeVariants> & {
    asChild?: boolean;
  }) {
  const Comp = asChild ? Slot.Root : "span";

  return (
    <Comp
      data-slot="badge"
      className={cn(badgeVariants({ tone }), className)}
      {...props}
    />
  );
}

export { Badge, badgeVariants };
