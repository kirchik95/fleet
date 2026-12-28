# Fleet interface

[Light reference](screenshots/design-system.png) · [Dark reference](screenshots/design-system-dark.png) · [Светлая тема](screenshots/ru/design-system.png) · [Тёмная тема](screenshots/ru/design-system-dark.png)

The [catalog](../crates/app/src/views/catalog.rs) renders the same GPUI components as the application. It runs only in the screenshot exporter. To refresh it, follow [the screenshot workflow](development.md#refresh-the-screenshots).

## Colour and emphasis

[The theme](../crates/app/src/theme.rs) resolves light, dark and system preferences. Use the role that matches the action.

| Role | Use |
| --- | --- |
| Primary | The next step, such as starting a task. Use amber with dark text in both themes. |
| Secondary | Navigation, refresh and cancel. Use a neutral border on the current surface. |
| Console | Open a job log from the map. Use white text on the console background. |
| Danger | Stop or remove. Keep the existing confirmation and availability checks in the controller. |
| ConfirmDanger | Confirm a specific stop or removal. Show the machine and target in the dialog and check both again before acting. |
| Disabled | No click listener. Keep the label visible while a request is pending. |
| Selection | Pair an amber tint with a border, a check mark or the position of a switch. |
| Status | Pair colour with a label or symbol. Show unavailable values as a dash. |

## Building screens

Use [shared components](../crates/app/src/views/design.rs) for actions, choices, switches, headings, panels, command previews and footers. [Controls](../crates/app/src/views/controls.rs) connect inputs and modal behaviour to the controller.

- Use the system typeface for labels and headings. Reserve monospace for commands, paths, output and measurements.
- Use 24 px sheet gutters, 36 px buttons, 8 px control corners and 12 px panel corners. Keep the header and actions fixed while the body scrolls.
- Keep Machines and Map connected to the same selection. Identify a task by both worker name and job ID.
- Keep search and filters above the scrolling machine list. Filtering changes only the visible rows. Keep fleet totals and the selected worker stable.
- Use a 14 px drag target above the bottom panel. Keep both panes usable and restore the default split on double-click.
- Reuse the embedded device illustrations. Render them once per application and scale them to fit their container.

Settings keeps a fixed sidebar and a scrolling content area. Group Machines, Monitoring and Statistics under Workspace. Group Appearance, Notifications, Integrations and Updates under Application. Keep the shared Rex switch in Integrations and the worker address in Add. Show Add, Manage and Diagnostics inside Machines.

## Motion

| Interaction | Behaviour |
| --- | --- |
| Menu opening | Fade in over 130 ms |
| Dashboard, settings, log tabs and agent details | Enter over 170 ms with 6 px of travel |
| Sheet opening | Enter over 190 ms with 12 px of travel |
| Notice | Fade in over 170 ms with 8 px of travel |
| View selector, switches and resource bars | Follow state changes with damped springs |
| Map during transfer or launch | Move a blue dot toward the worker. Use a local pulse while selecting a worker or submitting a request. |
| Running job | Pulse an amber dot at the worker. Keep the route still. |
| Job outcome | Send one dot back to the laptop after the worker’s history confirms the outcome. Use green for success and orange for failed or stopped jobs. |
| Download for review | Move a blue dot toward the laptop while retrieving changes. |
| Selected machine and settings sidebar | Offset the selected caption and slide the section highlight with damped springs. |

Map animations share a 2.4-second cycle capped at 24 fps. Keep labels and direction arrows static when Reduce Motion is on, the window is inactive, a modal is open, polling has failed or auto-refresh is paused. Reservations and CPU usage alone do not trigger motion.

On the job card, scale the bar to the usual duration on that worker. Hide the bar without a current estimate or once the estimate is reached. In the parallel test summary, count only suites that have passed, failed or been interrupted.

Keep animation IDs stable during polling. Reserve a separate ID for each view or tab. The app reads Reduce Motion on startup and when its main window becomes active. The screenshot exporter always renders the settled state.

## Review

Check Russian and English in both themes. Verify the default window at 1160 × 800 and a compact window at 920 × 620. Include the empty, disconnected and confirmation states. Use only public demo data for screenshots and the landing page.
