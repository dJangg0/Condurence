/**
 * Canvas ports. Every route gets its own handle on the node it leaves or enters, so a node with three
 * routes shows three ports on each side it uses. Port ids are derived from the routes and are not saved:
 * `graph.json` stays as it was, and a reload assigns the ids again from the routes' order.
 *
 * Each side always draws one spare port after the used ones, so a new route can be dragged from it.
 */

export type PortSide = "in" | "out";

export function portId(side: PortSide, index: number): string {
  return `${side}-${index}`;
}

/** The index a port id of this side carries, or null for a missing id or one from the other side. */
function indexOf(side: PortSide, id: string | null | undefined): number | null {
  if (!id) return null;
  const match = new RegExp(`^${side}-(\\d+)$`).exec(id);
  return match ? Number(match[1]) : null;
}

/** The port ids to draw on one side: each port in use, then one spare after the highest. */
export function portsToDraw(usedIds: ReadonlyArray<string | null | undefined>, side: PortSide): string[] {
  const used = [...new Set(usedIds.map((id) => indexOf(side, id)).filter((index): index is number => index !== null))].sort(
    (a, b) => a - b,
  );
  const spare = used.length > 0 ? used[used.length - 1] + 1 : 0;
  return [...used.map((index) => portId(side, index)), portId(side, spare)];
}

/** Horizontal position of port `index` among `count` ports on one side of a card, as a CSS percentage. */
export function portLeft(index: number, count: number): string {
  return `${((index + 1) * 100) / (count + 1)}%`;
}
