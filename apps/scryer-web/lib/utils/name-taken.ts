/**
 * Whether another record already has this name, ignoring case. A record that
 * keeps its own name passes, so an old duplicate stays editable.
 */
export function isNameTaken(
  records: ReadonlyArray<{ id: string; name: string }>,
  name: string,
  ownId: string | null,
): boolean {
  const key = name.trim().toLowerCase();
  const same = records.filter(
    (record) => record.name.trim().toLowerCase() === key,
  );
  return same.length > 0 && !same.some((record) => record.id === ownId);
}
