# Download WqShell

<script setup>
import Downloads from '../.vitepress/theme/Downloads.vue'
</script>

Choose the computer running WqShell. On a Mac, check **About This Mac**. For an M-series chip, choose Apple Silicon.

<Downloads />

## Verify your download

The Mac app is ad hoc signed and has not been notarized by Apple. The Windows executable is unsigned. Before opening the archive, compare its SHA-256 digest with SHA256SUMS from the same release.

- macOS — run `shasum -a 256 wqshell-macos-arm64.zip` in Downloads. Substitute the Intel filename if needed.
- Windows — run `Get-FileHash .\wqshell-windows-x64.zip -Algorithm SHA256` in PowerShell.

[Release notes](./changelog.md) · [Installation](./guide/install.md) · [Connect to a server](./guide/connect.md)
