// Row and toolbar actions are flat: a quiet chip at rest, a colour only where
// the action itself carries meaning. Destructive actions stay quiet until the
// pointer or focus is on them.
const quiet =
  "border-transparent bg-[var(--scry-chip)] hover:bg-[var(--scry-hover)]";

export const boxedActionButtonBaseClass =
  "h-9 w-9 border shadow-none transition-colors";

export const boxedTextActionButtonBaseClass =
  "h-9 border px-3 shadow-none transition-colors";

export const boxedActionButtonToneClass = {
  auto: `${quiet} text-[var(--scry-success-text)] hover:text-[var(--scry-success-text)]`,
  search: `${quiet} text-[var(--scry-info-text)] hover:text-[var(--scry-info-text)]`,
  accent: `${quiet} text-[var(--scry-accent-text)] hover:text-[var(--scry-accent-text)]`,
  accentBright:
    "border-transparent bg-[rgba(var(--scry-accent-rgb),0.16)] text-[var(--scry-accent-text)] hover:bg-[rgba(var(--scry-accent-rgb),0.26)] hover:text-[var(--scry-accent-text)]",
  edit: `${quiet} text-[var(--scry-text3)] hover:text-[var(--scry-ink2)]`,
  reorder: `${quiet} text-[var(--scry-text3)] hover:text-[var(--scry-ink2)]`,
  neutral: `${quiet} text-[var(--scry-muted)] hover:text-[var(--scry-ink2)]`,
  install:
    "border-transparent bg-primary text-primary-foreground hover:bg-[var(--scry-accent2)] hover:text-primary-foreground",
  upgrade:
    "border-transparent bg-[var(--scry-warning-bg)] text-[var(--scry-warning-text)] hover:bg-[var(--scry-warning-bg-strong)] hover:text-[var(--scry-warning-text)]",
  enabled:
    "border-transparent bg-[var(--scry-success-bg)] text-[var(--scry-success-text)] hover:bg-[var(--scry-success-bg-strong)] hover:text-[var(--scry-success-text)]",
  disabled: `${quiet} text-[var(--scry-faint)] hover:text-[var(--scry-ink2)]`,
  delete:
    "border-transparent bg-transparent text-[var(--scry-danger-text-soft)] hover:bg-[var(--scry-danger-bg-strong)] hover:text-[var(--scry-danger-text)] focus-visible:bg-[var(--scry-danger-bg-strong)]",
} as const;

export type BoxedActionButtonTone = keyof typeof boxedActionButtonToneClass;
