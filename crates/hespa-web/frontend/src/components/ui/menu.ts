// Shared class names for Radix dropdown menus, so every menu in the app looks the same.

/** `DropdownMenu.Content`: elevated surface, scales in from its trigger (see index.css). */
export const MENU_CONTENT =
  "hespa-menu z-50 min-w-[200px] overflow-hidden rounded-xl border border-border bg-popover p-1 text-popover-foreground shadow-md";

/** `DropdownMenu.Item`: 32px rows on desktop, 40px on touch. */
export const MENU_ITEM =
  "flex min-h-10 cursor-pointer select-none items-center gap-2.5 rounded-md px-2.5 text-sm text-foreground outline-none data-[highlighted]:bg-accent data-[disabled]:pointer-events-none data-[disabled]:opacity-50 sm:min-h-8 [&_svg]:h-4 [&_svg]:w-4 [&_svg]:shrink-0 [&_svg]:text-muted-foreground";

/** Destructive `DropdownMenu.Item`. */
export const MENU_ITEM_DANGER =
  "flex min-h-10 cursor-pointer select-none items-center gap-2.5 rounded-md px-2.5 text-sm text-destructive outline-none data-[highlighted]:bg-danger-soft sm:min-h-8 [&_svg]:h-4 [&_svg]:w-4 [&_svg]:shrink-0";

/** `DropdownMenu.Label`. */
export const MENU_LABEL = "truncate px-2.5 pb-1 pt-1.5 text-2xs font-medium text-subtle-foreground";

/** `DropdownMenu.Separator`. */
export const MENU_SEPARATOR = "-mx-1 my-1 h-px bg-border";
