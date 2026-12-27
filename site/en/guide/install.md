# Install WqShell

[Download](../download.md) the archive for the computer you use to connect. On macOS, check the chip in About This Mac.

Compare the archive digest with the matching release checksum. Extract the ZIP and move the Mac app into Applications or launch wqshell.exe on Windows.

The Mac build is ad hoc signed and the Windows build is unsigned. Confirm the source before opening. Check **Settings → About** for the installed version.

## Updates

The download page shows the highest complete version in each channel. With prereleases enabled, the app considers both channels and offers the highest version newer than your installation. A failed check clears stale offers and preserves skipped versions. A successful manual check lets you reconsider a skipped version.

In **Settings → About**, select Auto, CNB (China) or GitHub. Auto checks both sources and retries failed stable downloads from the other source using the same version and checksum. CNB supports stable releases only.

In **Settings → About**, choose whether to check daily or include prereleases. Select **Check for updates** to check now. You can review the release notes before downloading. WqShell verifies the signed manifest, archive size and SHA-256 digest.

Before restarting, save edits, finish file transfers, close sessions and stop forwarding rules. Keep the application in a writable folder. If installation fails, download the matching ZIP and fully exit the app before replacing it. On Windows, check the system tray.

[Your first SSH connection](./connect.md)
