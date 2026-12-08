import * as React from "react";

import { cn } from "@/lib/utils";

type AddNewButtonProps = Omit<React.ComponentProps<"button">, "children"> & {
  /** Leading icon (e.g. FolderPlus, Plus). */
  icon: React.ComponentType<{ className?: string }>;
  /** Button label. */
  label: React.ReactNode;
};

/**
 * The "add a new thing" affordance: an outline button with a sticker-yellow
 * icon, used to create a new item (root folder, library, channel, etc.).
 * Renders a bespoke button (not the shared Button primitive) so its strong
 * line isn't overridden by a variant border color.
 */
export function AddNewButton({
  icon: Icon,
  label,
  onClick,
  disabled,
  id,
  type = "button",
  className,
  ...props
}: AddNewButtonProps) {
  return (
    <button
      id={id}
      type={type}
      onClick={onClick}
      disabled={disabled}
      {...props}
      className={cn(
        "inline-flex h-10 items-center justify-center gap-2 whitespace-nowrap rounded-md border border-[var(--scry-border2)]! bg-transparent px-4 text-[13px] font-semibold text-[var(--scry-ink2)] transition-colors hover:bg-[var(--scry-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--scry-accent-ring)] disabled:pointer-events-none disabled:opacity-50 [&_svg]:shrink-0",
        className,
      )}
    >
      <Icon className="size-[18px] text-[var(--scry-accent-text)]" />
      {label}
    </button>
  );
}
