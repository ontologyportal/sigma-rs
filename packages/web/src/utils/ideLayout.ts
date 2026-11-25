/**
 * The IDE layout's placement rules, independent of dockview: which tabs are
 * the centered editor, the Manage dialog, or pane views; whether a saved
 * arrangement is still usable; and which pane a newly opened view joins.
 */

import { TAB_GROUPS, type TabName } from "../constants";

/** The tab rendered as the centered editor; also its dockview panel id. */
export const EDITOR_TAB: TabName = "edit";

/** The tab group shown as the Manage dialog instead of as panes. */
export const MANAGE_TABS: readonly TabName[] =
  TAB_GROUPS.find((g) => g.label === "Manage")?.tabs.map(([t]) => t) ?? [];

/** Where a tab renders in the IDE layout. */
export type PaneRole = "editor" | "manage" | "pane";

export function paneRole(tab: TabName): PaneRole {
  if (tab === EDITOR_TAB) return "editor";
  return MANAGE_TABS.includes(tab) ? "manage" : "pane";
}

/** Every tab that can be opened in a pane, `[tab, label]`, in nav order. */
export const PANE_VIEWS: readonly (readonly [TabName, string])[] =
  TAB_GROUPS.flatMap((g) => g.tabs).filter(([t]) => paneRole(t) === "pane");

/** `tab`'s nav label. */
export function viewLabel(tab: TabName): string {
  for (const g of TAB_GROUPS)
    for (const [t, label] of g.tabs) if (t === tab) return label;
  return tab;
}

/** The pane views not open in `open`, `[tab, label]`, in nav order. */
export function closedViews(
  open: readonly string[],
): (readonly [TabName, string])[] {
  return PANE_VIEWS.filter(([t]) => !open.includes(t));
}

/** A saved dockview snapshot (`localStorage` text), when it is still one
 *  this build can restore: it parses, it holds the editor panel, and every
 *  other panel is a known pane view (a tab renamed or removed since the
 *  save would otherwise restore as a blank panel). Null otherwise. */
export function parseSavedLayout<T extends object>(
  raw: string | null,
): T | null {
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const { grid, panels } = parsed as { grid?: unknown; panels?: unknown };
  if (!grid || !panels || typeof panels !== "object") return null;
  const ids = Object.keys(panels);
  if (!ids.includes(EDITOR_TAB)) return null;
  const known = new Set<string>([EDITOR_TAB, ...PANE_VIEWS.map(([t]) => t)]);
  return ids.every((id) => known.has(id)) ? (parsed as T) : null;
}

/** A keyboard command of the IDE layout. */
export type IdeCommand =
  | "nextRegion"
  | "prevRegion"
  | "toggleEditorFocus"
  | "toggleExpand"
  | "addPane"
  | "restore";

/** Each command's keys, as shown in tooltips and Settings. Ctrl is Ctrl on
 *  every platform, as in VS Code's own Ctrl+` binding. */
export const IDE_KEYS: Readonly<Record<IdeCommand, string>> = {
  nextRegion: "F6",
  prevRegion: "Shift+F6",
  toggleEditorFocus: "Ctrl+`",
  toggleExpand: "Ctrl+Shift+`",
  addPane: "Ctrl+\\",
  restore: "Esc",
};

/** The commands in the order Settings lists them, with what each does. */
export const IDE_KEY_HELP: readonly (readonly [IdeCommand, string])[] = [
  ["nextRegion", "Focus the next area: app bar, editor, each pane"],
  ["prevRegion", "Focus the previous area"],
  ["toggleEditorFocus", "Jump between the editor and the last-used pane"],
  ["toggleExpand", "Expand or restore the focused pane"],
  ["restore", "Restore an expanded pane"],
  ["addPane", "Add a pane"],
];

/** The command a keydown triggers, or null. Matches the physical backtick
 *  and backslash keys (`code`), so the bindings sit on the same keys under
 *  any keyboard layout. */
export function ideCommand(
  e: Pick<
    KeyboardEvent,
    "key" | "code" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey"
  >,
): IdeCommand | null {
  if (e.altKey || e.metaKey) return null;
  if (!e.ctrlKey) {
    if (e.key === "F6") return e.shiftKey ? "prevRegion" : "nextRegion";
    return e.key === "Escape" && !e.shiftKey ? "restore" : null;
  }
  if (e.code === "Backquote")
    return e.shiftKey ? "toggleExpand" : "toggleEditorFocus";
  return e.code === "Backslash" && !e.shiftKey ? "addPane" : null;
}

/** The index `step` places after `current` among `count` regions, wrapping
 *  around; from outside every region (-1), the first or the last. */
export function stepRegion(
  current: number,
  count: number,
  step: 1 | -1,
): number {
  if (current < 0) return step > 0 ? 0 : count - 1;
  return (current + step + count) % count;
}

/** `items` in reading order of their boxes: top to bottom, and left to
 *  right among boxes whose tops are within a few pixels of each other. */
export function readingOrder<T>(
  items: readonly T[],
  box: (item: T) => { top: number; left: number },
): T[] {
  const ROW_SLACK = 4;
  return items
    .map((item) => ({ item, at: box(item) }))
    .sort((a, b) =>
      Math.abs(a.at.top - b.at.top) > ROW_SLACK
        ? a.at.top - b.at.top
        : a.at.left - b.at.left,
    )
    .map(({ item }) => item);
}

/** The group a newly opened view joins: the active group unless it is the
 *  editor's (which takes no tabs), else the first other group, else null
 *  (the caller splits a new pane off the editor). */
export function pickTargetGroup(
  activeGroup: string | undefined,
  editorGroup: string | undefined,
  groups: readonly string[],
): string | null {
  if (activeGroup && activeGroup !== editorGroup) return activeGroup;
  return groups.find((g) => g !== editorGroup) ?? null;
}
