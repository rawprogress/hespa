import { Fragment, type ReactNode } from "react";
import { useExitList } from "@/lib/motion";

/**
 * Renders a keyed list whose removed rows fold away (height + fade) instead of vanishing.
 * New rows bring their own entrance (e.g. `hespa-enter-sm`).
 */
export function ExitRows<T>({
  items,
  getKey,
  render,
}: {
  items: T[];
  getKey: (item: T) => string;
  render: (item: T) => ReactNode;
}) {
  const list = useExitList(items, getKey, 200);
  return (
    <>
      {list.map(({ key, item, leaving }) =>
        leaving ? (
          <div key={key} className="hespa-row-out" inert>
            <div>{render(item)}</div>
          </div>
        ) : (
          <Fragment key={key}>{render(item)}</Fragment>
        )
      )}
    </>
  );
}
