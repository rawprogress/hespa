/**
 * Small immutable list / record helpers shared by the store's frame reducers.
 * None of them mutates its input; no-ops return the input unchanged so React can
 * skip the re-render.
 */

export interface WithId {
  id: string;
}

/** Replaces the entry with `item.id` in place, or adds `item` at the front / end. */
export function upsertById<T extends WithId>(
  list: T[],
  item: T,
  position: "prepend" | "append" = "prepend"
): T[] {
  if (list.some((x) => x.id === item.id)) {
    return list.map((x) => (x.id === item.id ? item : x));
  }
  return position === "prepend" ? [item, ...list] : [...list, item];
}

/** Replaces the entry with `item.id`; unknown ids leave the list unchanged. */
export function replaceById<T extends WithId>(list: T[], item: T): T[] {
  return list.some((x) => x.id === item.id)
    ? list.map((x) => (x.id === item.id ? item : x))
    : list;
}

/** Appends `item` unless an entry with its id already exists (the existing one wins). */
export function insertIfAbsent<T extends WithId>(list: T[], item: T): T[] {
  return list.some((x) => x.id === item.id) ? list : [...list, item];
}

/** Moves `item` to the front, dropping any older entry with the same id. */
export function moveToFront<T extends WithId>(list: T[], item: T): T[] {
  return [item, ...list.filter((x) => x.id !== item.id)];
}

/** Removes the entry with `id`; unknown ids leave the list unchanged. */
export function removeById<T extends WithId>(list: T[], id: string): T[] {
  return list.some((x) => x.id === id) ? list.filter((x) => x.id !== id) : list;
}

/** Drops `key` from a record; returns `record` when the key is absent. */
export function omitKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  if (!(key in record)) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

/** Sets `record[key] = value`, or drops the key when `value` is null/undefined. */
export function setOrOmitKey<T>(
  record: Record<string, T>,
  key: string,
  value: T | null | undefined
): Record<string, T> {
  if (value == null) return omitKey(record, key);
  return { ...record, [key]: value };
}

/** Indexes `list` by `keyOf`; later entries win on duplicate keys. */
export function indexBy<T>(list: readonly T[], keyOf: (item: T) => string): Record<string, T> {
  const map: Record<string, T> = {};
  for (const item of list) map[keyOf(item)] = item;
  return map;
}
