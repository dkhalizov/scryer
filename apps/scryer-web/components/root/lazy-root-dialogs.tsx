import { lazy, Suspense, useState, type ComponentProps } from "react";
import type { AddToCatalogDialog as AddToCatalogDialogView } from "./add-to-catalog-dialog";
import type { RequestMediaDialog as RequestMediaDialogView } from "./request-media-dialog";

// The header's add and request dialogs are closed at first paint. These
// stand-ins take the same props and load each dialog when it first opens,
// which keeps them out of the shell's startup chunks. The phone search
// overlay stays a static import: it focuses its input on mount, and iOS
// raises the keyboard only inside the tap that opened it.
const LazyAddToCatalogDialog = lazy(() =>
  import("./add-to-catalog-dialog").then((m) => ({
    default: m.AddToCatalogDialog,
  })),
);
const LazyRequestMediaDialog = lazy(() =>
  import("./request-media-dialog").then((m) => ({
    default: m.RequestMediaDialog,
  })),
);

/** True from the first render with `open` set; stays true so close animations and state survive. */
function useOpenedOnce(open: boolean) {
  const [opened, setOpened] = useState(open);
  if (open && !opened) setOpened(true);
  return opened || open;
}

export function AddToCatalogDialog(
  props: ComponentProps<typeof AddToCatalogDialogView>,
) {
  return useOpenedOnce(props.open) ? (
    <Suspense fallback={null}>
      <LazyAddToCatalogDialog {...props} />
    </Suspense>
  ) : null;
}

export function RequestMediaDialog(
  props: ComponentProps<typeof RequestMediaDialogView>,
) {
  return useOpenedOnce(props.open) ? (
    <Suspense fallback={null}>
      <LazyRequestMediaDialog {...props} />
    </Suspense>
  ) : null;
}
