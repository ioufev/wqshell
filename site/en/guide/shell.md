# Shell integration

Enable Shell integration in terminal settings. Open another SSH session to test it without interrupting running jobs.

In Bash or Zsh, run `cd /tmp` followed by `pwd`. Use directory linking in Files and verify the path.

Run `ls -la` and try collapsing the recognized command output. Custom prompts and nested shells can interrupt directory or command detection.

[Remote files](./files.md)

## Save a command from history

In **Command history → Recent commands**, click the star to save a command for all hosts. To restrict it to the current host, right-click the favorite, choose Edit and select **Current host**. Names are optional.

Search by name or command. Drag favorites within the same scope to reorder them. Click a command to insert it for review. Run executes a single line immediately. Click the star again to remove a favorite without deleting history.

With Shell integration enabled, recent Bash and Zsh commands appear when the prompt returns. Very long commands, potentially sensitive input and commands omitted by your shell may be absent. Refresh reads the last 64 KiB of the login shell’s default history file.
