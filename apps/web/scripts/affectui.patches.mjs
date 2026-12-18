// Patches to affectUI Pro files, applied by scripts/affectui.mjs to the registry's text on every
// build. Each is [the exact text to find, what replaces it], and must match exactly once; a patch
// that stops matching fails the build, so an upstream change is read rather than lost.
//
// Keep them few and small: they add a prop where a component hard-codes sample content, and
// never change what a component does with its own data. Only the needle and its replacement live
// here, never a copied block of the component (this file is public; the component is not).

export const PATCHES = {
  // App Shell ships the sample menus of its showcase (Invite people, Billing, Language, Log out,
  // and a ⌘K menu of made-up commands), with no prop to replace them. These give it four:
  // workspaceItems and accountItems replace the two menus, commands replaces the ⌘K menu's sample
  // groups (its "Go to" group stays), and onCommand is told when one of ours is run.
  'app-shell.tsx': [
    // A sidebar item may carry a colour for its icon: a project folder shows its project's hue.
    [
      'export type ShellNavItem = { label: string; icon: IconSvgElement; /** Small number at the end, e.g. unread items */ count?: number };',
      'export type ShellNavItem = { label: string; icon: IconSvgElement; /** Small number at the end, e.g. unread items */ count?: number; /** (fleet patch) The icon\'s colour, e.g. a project\'s hue */ color?: string };',
    ],
    [
      '                      <Icon icon={item.icon} size={16} />\n                      <span className="ui-as-side__text" title={item.label}>',
      // A CSS colour (a token's var()) cannot go in the SVG's stroke attribute, and the shell's CSS
      // colours a sidebar icon with its own --muted / --ink; a wrapper redefines those two for it.
      '                      <span style={item.color ? ({ "--muted": item.color, "--ink": item.color, display: "contents" } as CSSProperties) : undefined}><Icon icon={item.icon} size={16} /></span>\n                      <span className="ui-as-side__text" title={item.label}>',
    ],
    [
      // The props' end: affectUI's own mark follows the type since 2026-12-16.
      '  className?: string;\n};\n\n/** affectUI\'s mark',
      '  className?: string;\n' +
        '  /** (fleet patch) The workspace menu, in place of the sample one */\n' +
        '  workspaceItems?: MenuItem[];\n' +
        '  /** (fleet patch) The account menu, in place of the sample one */\n' +
        '  accountItems?: MenuItem[];\n' +
        '  /** (fleet patch) The search menu\'s groups after "Go to", in place of the samples */\n' +
        '  commands?: CommandGroup[];\n' +
        '  /** (fleet patch) A command of `commands` was run */\n' +
        '  onCommand?: (id: string, query?: string) => void;\n' +
        '};\n\n/** affectUI\'s mark',
    ],
    [
      '  rail: railNav,\n}: AppShellProps) {',
      '  rail: railNav,\n  workspaceItems: givenWorkspaceItems,\n  accountItems,\n  commands,\n  onCommand,\n}: AppShellProps) {',
    ],
    ['  const workspaceItems: MenuItem[] = [', '  const workspaceItems: MenuItem[] = givenWorkspaceItems ?? ['],
    [
      '      items={[\n        {\n          label: "Language",',
      '      items={accountItems ?? [\n        {\n          label: "Language",',
    ],
    [
      'const commandGroups = defaultGroups.map((g) => (g.id === "go" ? goTo : g));',
      'const commandGroups = commands ? [goTo, ...commands] : defaultGroups.map((g) => (g.id === "go" ? goTo : g));',
    ],
    [
      '            onRun={(id) => {\n              closeSearch();\n              if (id.startsWith("go:")) go(id.split(":").slice(2).join(":"));',
      '            onRun={(id, query) => {\n              closeSearch();\n              if (id.startsWith("go:")) go(id.split(":").slice(2).join(":"));\n              else onCommand?.(id, query);',
    ],
    // MenuButton's button is named by its current choice alone ("failed", "bioins"), which tells a
    // screen reader nothing about which filter it is. `label` names it: "Status: failed".
    [
      '  className,\n}: {\n  value: T;\n  options: { value: T; label: string }[];',
      '  className,\n  label,\n}: {\n' +
        '  /** (fleet patch) What the menu chooses, e.g. "Status": with the choice, its accessible name */\n' +
        '  label?: string;\n  value: T;\n  options: { value: T; label: string }[];',
    ],
    [
      'aria-expanded={open} onClick={() => toggle()}>',
      'aria-expanded={open} aria-label={label ? `${label}: ${current?.label ?? ""}` : undefined} onClick={() => toggle()}>',
    ],
  ],
  'data-table.tsx': [
    // Data Table takes its rows once, as a spreadsheet's starting data. The roadmap's ticket list
    // is the fleet's copy of Jira, read again every minute: the table follows the rows it is given
    // (read only there, so there is no edit of its own to lose).
    [
      '  const [rows, setRowsState] = useState(initialRows);\n',
      '  const [rows, setRowsState] = useState(initialRows);\n' +
        '  // (fleet patch) Newer rows from the caller replace the shown ones\n' +
        '  useEffect(() => setRowsState(initialRows), [initialRows]);\n',
    ],
    // A link cell shows its whole URL; a ticket's is shown as its key.
    [
      '  /** false makes the column read only – edits, pastes and clears skip it */\n  editable?: boolean;\n',
      '  /** false makes the column read only – edits, pastes and clears skip it */\n  editable?: boolean;\n' +
        '  /** (fleet patch) What a link cell shows for its URL – defaults to the URL */\n' +
        '  display?: (url: string) => string;\n',
    ],
    [
      '        {text(value).replace(/^https?:\\/\\//, "")}\n',
      '        {column.display ? column.display(text(value)) : text(value).replace(/^https?:\\/\\//, "")}\n',
    ],
    // The roadmap shows the ticket of the row clicked beside the table, and drags a row out of the
    // table onto the planner. Two props: one told when a person moves the active cell to another row, and one that
    // takes a press on a cell, so the press drags the row instead of a range following the pointer.
    [
      '  onSelectionChange?: (ids: string[]) => void;\n  className?: string;\n};',
      '  onSelectionChange?: (ids: string[]) => void;\n' +
        '  /** (fleet patch) A person moved the active cell to another row (a click, the keys) */\n' +
        '  onActiveRowChange?: (id: string | null) => void;\n' +
        '  /** (fleet patch) Rows are dragged out of the table: a press on a cell picks that cell and comes here with its row, and no range follows the pointer */\n' +
        '  onRowDrag?: (id: string, e: ReactPointerEvent) => void;\n' +
        '  className?: string;\n};',
    ],
    [
      '  onSelectionChange,\n  className,\n}: DataTableProps) {',
      '  onSelectionChange,\n  onActiveRowChange,\n  onRowDrag,\n  className,\n}: DataTableProps) {',
    ],
    [
      '    else if (!sel.current.anchor) setAnchor(sel.current.active ?? { r, c });\n    setActive({ r, c });\n  };',
      '    else if (!sel.current.anchor) setAnchor(sel.current.active ?? { r, c });\n    setActive({ r, c });\n' +
        '    // (fleet patch) Told only when a person moves it: a click or a key, never rows changing under it\n' +
        '    onActiveRowChange?.(view[r]?.id ?? null);\n  };',
    ],
    [
      '      select({ r, c }, e.shiftKey);\n      setDragging(true);\n',
      '      select({ r, c }, e.shiftKey);\n' +
        '      // (fleet patch) A row dragged out of the table takes the press; Shift still extends a range\n' +
        '      if (onRowDrag && !e.shiftKey && view[r]) onRowDrag(view[r].id, e);\n' +
        '      else setDragging(true);\n',
    ],
    [
      '            data-dragging={dragging || undefined}\n',
      '            data-dragging={dragging || undefined}\n            data-row-drag={onRowDrag ? "" : undefined}\n',
    ],
    [
      '.ui-dt__table td[data-cell] { cursor: cell; }',
      '.ui-dt__table td[data-cell] { cursor: cell; }\n.ui-dt__scroll[data-row-drag] td[data-cell] { cursor: grab; }',
    ],
    // A text or number cell's hover title can say more than the cell shows: the roadmap's size column
    // shows "5 pts", and its hover gives complexity, effort and the forecast behind them.
    [
      '  /** Shows the values of a number column, e.g. (n) => `$${n}` – defaults to grouped digits */',
      '  /** (fleet patch) The row key holding a text or number cell hover title, in place of the cell text */\n' +
        '  hint?: string;\n' +
        '  /** Shows the values of a number column, e.g. (n) => `$${n}` – defaults to grouped digits */',
    ],
    [
      '    <span className="ui-dt__text" dir="auto" title={text(value) || undefined}>',
      '    <span className="ui-dt__text" dir="auto" title={(column.hint && text(row[column.hint])) || text(value) || undefined}>',
    ],
    [
      '      <span className="ui-dt__text" title={minus(full.format(value))}>',
      '      <span className="ui-dt__text" title={(column.hint && text(row[column.hint])) || minus(full.format(value))}>',
    ],
    // A cell can hold a small control of the caller's (the roadmap's size column: a spinner while
    // a ticket is being estimated, a button to ask for one), rendered as it is. A press on a
    // button there presses the button: it neither picks the cell nor drags the row.
    [
      '  /** false makes the column read only – edits, pastes and clears skip it */\n  editable?: boolean;\n',
      '  /** false makes the column read only – edits, pastes and clears skip it */\n  editable?: boolean;\n' +
        '  /** (fleet patch) The cell value is a React node of the caller, rendered as it is; a press on a button in it presses the button */\n' +
        '  node?: boolean;\n' +
        '  /** (fleet patch) The row key a column sorts and copies by – defaults to its own (a node column has no text of its own) */\n' +
        '  sortBy?: string;\n',
    ],
    [
      'function Value({ column, row, tone }: { column: DataColumn; row: DataRow; tone: Record<string, TagTone> }) {\n  const value = row[column.key];\n',
      'function Value({ column, row, tone }: { column: DataColumn; row: DataRow; tone: Record<string, TagTone> }) {\n  const value = row[column.key];\n' +
        '  // (fleet patch) A caller node, as it is\n' +
        '  if (column.node) return <>{value}</>;\n',
    ],
    [
      '      if ((e.target as HTMLElement).closest("a")) return;',
      '      if ((e.target as HTMLElement).closest(columns[c]?.node ? "a, button" : "a")) return;',
    ],
    [
      '      const x = a[sort.key];\n      const y = b[sort.key];',
      '      // (fleet patch) A column may sort by another key of the row\n' +
        '      const by = col?.sortBy ?? sort.key;\n      const x = a[by];\n      const y = b[by];',
    ],
    [
      '          .map((col) => text(row[col.key]).replace(/[\\t\\n]/g, " "))',
      '          .map((col) => text(row[col.sortBy ?? col.key]).replace(/[\\t\\n]/g, " "))',
    ],
    // Keys on a button in a cell are the button's (Tab moves on, Enter and Space press it), not
    // the grid's.
    [
      '  const onKeyDown = (e: KeyboardEvent) => {\n    if (editing) return;',
      '  const onKeyDown = (e: KeyboardEvent) => {\n    if (editing) return;\n' +
        '    // (fleet patch) A button in a cell keeps its keys\n' +
        '    if ((e.target as HTMLElement).closest?.("td button")) return;',
    ],
  ],
  // Case Model draws a run of its own, on its own clock (a showcase). `states` shows a real case
  // instead: the clock stands still, and what is done, under way or waiting is what it says, by
  // the id of each task, milestone and case file item (an item it does not name is in the file).
  'case-model.tsx': [
    [
      '  onPlan?: (taskId: string) => void;\n  className?: string;\n};',
      '  onPlan?: (taskId: string) => void;\n  className?: string;\n' +
        '  /** (fleet patch) A real case: each id\'s state, the clock held still */\n' +
        '  states?: Record<string, "waiting" | "active" | "approval" | "done">;\n' +
        '  /** (fleet patch) More on a stage, by its id, at its top right beside its name */\n' +
        '  stageExtra?: Record<string, ReactNode>;\n' +
        '  /** (fleet patch) More at the foot of a task\'s card, by the task\'s id */\n' +
        '  cardExtra?: (taskId: string) => ReactNode;\n};',
    ],
    [
      'onApprove, onPlan, className }: CaseModelProps) {',
      'onApprove, onPlan, className, states, stageExtra, cardExtra }: CaseModelProps) {',
    ],
    // `stageExtra`: what the page puts on a stage (the fleet: its sprint's actions), at its top
    // right; the name's tag leaves it room. Nothing changes without the prop.
    [
      '                <span className="ui-csm__stage-label" dir="auto" title={s.label?.trim() || undefined}>\n' +
        '                  {s.label?.trim() || "Stage"}\n' +
        '                </span>\n',
      '                <span className="ui-csm__stage-label" dir="auto" title={s.label?.trim() || undefined} style={stageExtra?.[s.id] != null ? { maxWidth: "calc(100% - 84px)" } : undefined}>\n' +
        '                  {s.label?.trim() || "Stage"}\n' +
        '                </span>\n' +
        '                {stageExtra?.[s.id] != null ? (\n' +
        '                  <span style={{ position: "absolute", top: 7, insetInlineEnd: 8 }}>{stageExtra[s.id]}</span>\n' +
        '                ) : null}\n',
    ],
    // `cardExtra`: what the page adds to a task's card (the fleet: its sprint and moves), under
    // what affectUI shows there. Inside the card, so a click on it keeps the card open.
    [
      '          ) : null}\n        </div>\n      ) : null}\n\n      {/* A milestone\'s card */}',
      '          ) : null}\n          {cardExtra?.(card.id)}\n        </div>\n      ) : null}\n\n      {/* A milestone\'s card */}',
    ],
    // Types only (a non-null assertion, no change at run time): the loop's condition already rules
    // out null, which TypeScript does not carry into the update clause under this app's strict
    // settings.
    [
      'p !== document.documentElement; p = p.parentElement)',
      'p !== document.documentElement; p = p!.parentElement)',
    ],
    // A real case (`states`): the clock stands far past every light's run, so what is done counts
    // as met and no wire or wave plays; the run's simulated timers are not shown. Behaviour
    // changes only under the new prop: without it the component is exactly affectUI's.
    ['  const [clock, setClock] = useState(0);', '  const [clock, setClock] = useState(states ? 1e9 : 0);'],
    [
      '<span className="ui-csm__count">{secs(at(task.id) - started)}</span>',
      '<span className="ui-csm__count">{states ? "" : secs(at(task.id) - started)}</span>',
    ],
    [
      '<span className="ui-csm__count">{secs(clock - started)}</span>',
      '<span className="ui-csm__count">{states ? "" : secs(clock - started)}</span>',
    ],
    [
      '<dd>{stateOf(card) === "done" ? secs(at(card.id) - startOf(card.id))',
      '<dd>{states ? (stateOf(card) === "done" ? "Done" : clock >= startOf(card.id) ? "Under way" : "Not yet") : stateOf(card) === "done" ? secs(at(card.id) - startOf(card.id))',
    ],
    ['  const [playing, setPlaying] = useState(true);', '  const [playing, setPlaying] = useState(!states);'],
    [
      '  const at = (id: string) => plan.done.get(id) ?? Infinity;\n  const startOf = (id: string) => plan.start.get(id) ?? Infinity;',
      '  const at = (id: string) =>\n' +
        '    states ? (states[id] === "done" || (states[id] === undefined && itemById.has(id)) ? 0 : Infinity) : (plan.done.get(id) ?? Infinity);\n' +
        '  const startOf = (id: string) =>\n' +
        '    states ? (["active", "approval", "done"].includes(states[id] ?? "") ? 0 : Infinity) : (plan.start.get(id) ?? Infinity);',
    ],
  ],
  // Calendar draws meetings: every one has a time. A whole-day event (a trip, a holiday) shows in
  // its month view as "All day" in place of a time of midnight. Nothing changes without the prop.
  'calendar.tsx': [
    [
      '  link?: { label?: string; href: string; icon?: ReactNode };\n};',
      '  link?: { label?: string; href: string; icon?: ReactNode };\n' +
        '  /** (fleet patch) A whole-day event: "All day" in its month view, in place of a time */\n' +
        '  allDay?: boolean;\n};',
    ],
    [
      '<span className="ui-cal__row-time">{clock(a)}</span>',
      '<span className="ui-cal__row-time">{e.allDay ? "All day" : clock(a)}</span>',
    ],
  ],
}
