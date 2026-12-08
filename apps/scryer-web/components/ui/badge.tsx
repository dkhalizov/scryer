import * as React from "react";
import { cva, type VariantProps } from "class-variance-authority";
import { Slot } from "radix-ui";

import { cn } from "@/lib/utils";

const badgeVariants = cva(
  "inline-flex w-fit shrink-0 items-center justify-center gap-1 overflow-hidden whitespace-nowrap rounded-full border border-transparent px-2 py-0.5 text-xs font-semibold tabular-nums transition-colors [&>svg]:pointer-events-none [&>svg]:size-3",
  {
    variants: {
      tone: {
        neutral: "bg-[var(--scry-chip)] text-[var(--scry-text3)]",
        // Healthy states stay tinted; states that need the owner are solid stickers.
        positive: "bg-[var(--scry-success-bg)] text-[var(--scry-success-text)]",
        warning:
          "bg-[var(--scry-warning-solid)] text-[var(--scry-warning-on-solid)]",
        negative:
          "bg-[var(--scry-danger-solid)] text-[var(--scry-danger-on-solid)]",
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
