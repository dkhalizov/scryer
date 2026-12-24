import type { ReactNode } from "react";
import { HardDrive } from "lucide-react";
import {
  TitleWorkspaceSectionCard,
  TitleWorkspaceSectionHeader,
} from "@/components/views/media-content/title-workspace-primitives";
import { useTranslate } from "@/lib/context/translate-context";

type TitleFilesOnDiskRailProps = {
  children: ReactNode;
  action?: ReactNode;
  footer?: ReactNode;
  variant?: "panel" | "workspace";
};

export function TitleFilesOnDiskRail({
  children,
  action,
  footer,
  variant = "panel",
}: TitleFilesOnDiskRailProps) {
  const t = useTranslate();

  if (variant === "workspace") {
    return (
      <TitleWorkspaceSectionCard>
        <TitleWorkspaceSectionHeader
          icon={HardDrive}
          title={t("title.files")}
          action={action ? <div className="shrink-0">{action}</div> : null}
        />
        <div className="border-t border-[var(--scry-line3)] pt-3">
          {children}
        </div>
        {footer}
      </TitleWorkspaceSectionCard>
    );
  }

  return (
    <section className="space-y-3 border-t border-[var(--scry-border)] pb-2 pt-5">
      <div className="flex items-center gap-2.5">
        <HardDrive className="h-4 w-4 shrink-0 text-[var(--scry-muted3)]" />
        <h2 className="text-[20px] font-bold text-[var(--scry-ink2)]">
          {t("title.files")}
        </h2>
        {action ? <div className="ml-auto shrink-0">{action}</div> : null}
      </div>
      {children}
      {footer}
    </section>
  );
}
