# System overview

Select a terminal to see its server in the left monitor. Open system information next to the IP address for the OS, kernel, CPU and uptime.

Compare CPU, memory and load over several samples. Choose the network interface carrying the traffic you are investigating.

Use the process list to inspect memory consumers. If the sidebar is hidden, find the active server address in the bottom status bar.

[Inspect processes](./processes.md)

## Explore a resource

Click to select a sidebar item and double-click for details. In the system window, choose a time range, pause sampling or expand logical processors. The sidebar highlights sustained high resource usage. Double-click a process to inspect it.

Double-click the network panel to see SSH latency and traffic trends. The interface selector affects traffic graphs only. A manual speed test transfers data over the current SSH connection in both directions.

## Find large files

Double-click the disk heading or empty space for an overview. Double-click a mount to compare its files and folders by size. Open a folder with a double-click and use the breadcrumb to go back. Right-click an entry to copy its path or locate it in Files.

Scanning stays within the current filesystem. You can cancel a scan. Permission errors and interrupted scans can leave totals incomplete.

## Investigate resource usage

Open diagnostics in System monitor. Compare disk activity with process I/O to identify sustained reads or writes. Temperature and GPU readings depend on remote drivers and sensors and may be unavailable in a VM.

Open Services from the bottom toolbar or its overflow menu for systemd status and logs. For periodic spikes, compare Cron jobs and systemd timers under Scheduled tasks. Check the user or system scope before making changes.
