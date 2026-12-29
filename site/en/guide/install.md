# Install WqShell

[Download](../download.md) the archive for the computer you use to connect. On macOS, check the chip in About This Mac.

Compare the archive digest with the matching release checksum. Extract the ZIP and move the Mac app into Applications or launch wqshell.exe on Windows.

The Mac build is ad hoc signed and the Windows build is unsigned. Confirm the source before opening. Check **Settings → About** for the installed version.

## Updates

The app checks only stable releases. Background failures are silent. A successful manual check lets you reconsider a skipped version.

In **Settings → About**, use the arrow beside the update button to choose Automatic, CNB or GitHub. Automatic checks both sources and retries downloads from the other source using the same version and checksum.

At startup, WqShell checks quietly if at least 24 hours have passed since the last check. A blue dot beside Settings and About indicates an update. Select **Check for updates** at any time or **Update to** to review release notes. Downloads require confirmation. WqShell verifies the signed manifest, archive size and SHA-256 digest.

Before restarting, save edits, finish file transfers, close sessions and stop forwarding rules. Keep the application in a writable folder. If installation fails, download the matching ZIP and fully exit the app before replacing it. On Windows, check the system tray.

[Your first SSH connection](./connect.md)
