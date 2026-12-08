import { cn } from "@/lib/utils";

const WORDMARK_URL = `url(${import.meta.env.BASE_URL}scryer-wordmark-simple.svg)`;

/**
 * The Scryer wordmark in one flat colour. The SVG is only a mask; the fill is
 * `--scry-ink`, so it follows light, dark and every palette without per-theme
 * artwork. Size it with `className` (the mark is 6:1).
 */
export function BrandWordmark({ className }: { className?: string }) {
  return (
    <span
      role="img"
      aria-label="Scryer"
      className={cn("block aspect-[6/1] bg-[var(--scry-ink)]", className)}
      style={{
        WebkitMask: `${WORDMARK_URL} center / contain no-repeat`,
        mask: `${WORDMARK_URL} center / contain no-repeat`,
      }}
    />
  );
}
