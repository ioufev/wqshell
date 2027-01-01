# Tabs and split terminals

Double-click a saved host to open a session. Select a tab to switch the tools and monitor to that connection.

![WqShell · Tabs and split terminals (sample data)](/screenshots/en-split.png)

Use the tab menu to split the workspace. Drag tabs between panes. When many tabs are open, use the overflow menu to locate the rest.

Double-click a word to select it. Drag past the viewport edge to extend a selection through scrollback. Check pasted commands before pressing Enter.

[Keyboard shortcuts](./shortcuts.md)

## Reconnect or resume a task

- Open Connection manager with the grid button next to host search. Use the split button above the terminal to work side by side.
- The [reopen shortcut](./shortcuts.md) reconnects to a recently closed host. Each window remembers up to ten entries. A regular SSH connection cannot restore running programs or replay commands.
- To resume work after disconnecting, open a persistent terminal (tmux) from the tab menu and create a session before starting the task. Reconnect and select that session later. Sessions do not survive server reboots or termination.
