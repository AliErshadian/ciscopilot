# CiscoPilot

CiscoPilot is a desktop application for discovering, monitoring, and managing Cisco IOS networks over SSH. It connects to all configured devices in parallel, builds a topology map from Cisco Discovery Protocol (CDP) data, collects DHCP leases, tracks interface changes, runs diagnostic commands, and saves configuration backups.

The application is written in Rust and uses eframe/egui for its interface and Tokio for asynchronous networking. It can also run without a graphical interface for continuous or one-time monitoring.

**Current version:** 0.2.0

## Contents

- [Features](#features)
- [Requirements](#requirements)
- [Installation](#installation)
- [Preparing Cisco Devices](#preparing-cisco-devices)
- [Configuration](#configuration)
- [Running the Application](#running-the-application)
- [User Guide](#user-guide)
- [Keyboard Shortcuts](#keyboard-shortcuts)
- [How Discovery and Monitoring Work](#how-discovery-and-monitoring-work)
- [Generated Files](#generated-files)
- [Architecture](#architecture)
- [Project Structure](#project-structure)
- [Development and Testing](#development-and-testing)
- [Security](#security)
- [Troubleshooting](#troubleshooting)
- [Current Limitations](#current-limitations)

## Features

- **Parallel discovery:** Starts discovery on every configured device at the same time, subject to an optional connection limit.
- **Interactive topology map:** Displays devices and CDP links, with zooming, panning, searching, draggable nodes, and optional DHCP clients.
- **Inventory management:** Adds, edits, and removes devices from the GUI without restarting the application.
- **Automatic monitoring:** Periodically collects command output and evaluates interface health.
- **Change detection:** Records interfaces going up or down and changes to interface IP addresses.
- **Parallel command console:** Runs `show`, `ping`, and `traceroute` commands on selected devices simultaneously.
- **Configuration backups:** Saves running configurations and compares any two backups line by line.
- **DHCP visibility:** Lists leases with IP addresses, MAC addresses, lease expiration, and the serving router.
- **Reports:** Exports network reports as HTML or JSON and monitoring events as CSV.
- **Persistent settings:** Saves the monitoring interval, topology root, monitoring commands, and appearance.
- **Dark and light themes:** Switches themes immediately from the header or the Settings page.
- **Headless operation:** Runs discovery and monitoring from a terminal or automation script.

## Requirements

### Build requirements

- Rust toolchain supporting **Rust edition 2024** (Rust 1.85 or later), including Cargo.
- A C compiler and linker.
- `pkg-config` and the development files for **libssh2**. The project's `.cargo/config.toml` sets `LIBSSH2_SYS_USE_PKG_CONFIG=1`, so the build uses the system libssh2 installation.
- On Linux, the desktop build needs the usual windowing and graphics development libraries used by eframe, such as X11 or Wayland, xkbcommon, and OpenGL.

### Network requirements

- Cisco IOS devices with SSH enabled.
- A username and password for each device.
- Network access from the computer running CiscoPilot to each device's SSH port, normally TCP 22.
- CDP enabled on devices and interfaces that should appear as connected links.
- An account with sufficient privileges to run the requested commands. Reading `show running-config` usually requires privileged access.

## Installation

### 1. Install dependencies

On Debian or Ubuntu:

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libssh2-1-dev libssl-dev \
  libx11-dev libxcursor-dev libxrandr-dev libxi-dev libxkbcommon-dev \
  libwayland-dev libgl1-mesa-dev
```

On Fedora:

```bash
sudo dnf install gcc gcc-c++ pkgconf-pkg-config libssh2-devel openssl-devel \
  libX11-devel libXcursor-devel libXrandr-devel libXi-devel libxkbcommon-devel \
  wayland-devel mesa-libGL-devel
```

On macOS, install the Xcode command line tools and libssh2:

```bash
xcode-select --install
brew install libssh2 pkg-config
```

If Homebrew's libraries are not found during the build, point `pkg-config` to them:

```bash
export PKG_CONFIG_PATH="$(brew --prefix libssh2)/lib/pkgconfig:${PKG_CONFIG_PATH}"
```

The primary development platform is Linux.

### 2. Install Rust

Install Rust using [rustup](https://rustup.rs/) if it is not already installed:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Verify the installation:

```bash
rustc --version
cargo --version
```

### 3. Clone and build

```bash
git clone https://github.com/AliErshadian/ciscopilot.git
cd ciscopilot
cargo build --locked
```

For an optimized release build:

```bash
cargo build --release --locked
```

The resulting binaries are `target/debug/ciscopilot` and `target/release/ciscopilot`.

## Preparing Cisco Devices

The following example enables SSH and CDP on a Cisco IOS router. Replace the example credentials and domain with values appropriate for your network.

```text
enable
configure terminal
hostname RouterSSH
ip domain-name lab.local
username admin privilege 15 secret YOUR_PASSWORD
crypto key generate rsa modulus 2048
ip ssh version 2
cdp run

line vty 0 15
 login local
 transport input ssh
 exit

end
```

Some older IOS versions generate RSA keys with the interactive `crypto key generate rsa` command. If CDP is disabled on a particular interface, enable it there with `cdp enable`.

CiscoPilot prefers the `diffie-hellman-group14-sha1` key exchange algorithm for compatibility with its target Cisco IOS devices. The router must support an algorithm that libssh2 can negotiate.

## Configuration

CiscoPilot reads and writes all configuration and output files relative to the **current working directory**. Run it from the directory containing `devices.json` and `commands.json`.

| File | Required | Purpose |
| --- | --- | --- |
| `devices.json` | Yes | Device inventory and SSH credentials |
| `commands.json` | Yes | Commands executed during each monitoring cycle |
| `settings.json` | No | Monitoring interval, theme, and topology root |

### Device inventory: `devices.json`

```json
{
  "devices": [
    {
      "name": "RouterSSH",
      "host": "192.168.1.1",
      "username": "admin",
      "password": "YOUR_PASSWORD",
      "port": 22,
      "device_type": "cisco_ios"
    },
    {
      "name": "R2",
      "host": "192.168.1.2",
      "username": "admin",
      "password": "YOUR_PASSWORD",
      "port": 22,
      "device_type": "cisco_ios"
    }
  ]
}
```

| Field | Type | Description |
| --- | --- | --- |
| `name` | String | Unique device name displayed throughout the application. Use the router's hostname to help match CDP neighbors. |
| `host` | String | Unique management IP address or DNS hostname. |
| `username` | String | SSH username. |
| `password` | String | SSH password, stored as plaintext in this file. |
| `port` | Number | SSH port from 1 to 65535. The GUI defaults to 22. |
| `device_type` | String | Device platform identifier. Use `cisco_ios`. |

Both configuration files must exist at startup. To begin with an empty inventory and add devices through the GUI, use:

```json
{
  "devices": []
}
```

Devices saved through the GUI are validated. Names, hosts, usernames, and passwords are required. Each device must have a unique name and host. Names that produce the same log filename are also rejected; for example, `R 1` and `R_1` both produce `R_1.log`.

### Monitoring commands: `commands.json`

```json
{
  "commands": [
    {
      "name": "Interface Status",
      "command": "show ip interface brief",
      "enabled": true
    },
    {
      "name": "Routing Table",
      "command": "show ip route",
      "enabled": true
    },
    {
      "name": "Device Version",
      "command": "show version",
      "enabled": false
    },
    {
      "name": "CDP Neighbors",
      "command": "show cdp neighbors detail",
      "enabled": true
    },
    {
      "name": "Running Configuration",
      "command": "show running-config",
      "enabled": false
    }
  ]
}
```

Only commands with `"enabled": true` run during monitoring. Keep the exact command `show ip interface brief` enabled so CiscoPilot can populate the Interfaces page, calculate health, and detect interface changes.

Discovery always runs `show cdp neighbors detail` and `show ip dhcp binding`, independently of this list.

You can edit this list in **Settings**. Changes saved there apply to the next monitoring cycle.

### Application settings: `settings.json`

```json
{
  "interval_seconds": 30,
  "light_theme": false,
  "root_device": "RouterSSH"
}
```

| Field | Default | Description |
| --- | --- | --- |
| `interval_seconds` | `30` | Seconds to wait after a monitoring cycle before starting the next one. |
| `light_theme` | `false` | `false` selects the dark theme; `true` selects the light theme. |
| `root_device` | `"RouterSSH"` | Device placed at the top of the topology. If it does not exist, the first inventory device is used. |

The file is created when settings are first saved. Missing fields use their default values. The Settings page accepts intervals from 5 seconds to 24 hours (86,400 seconds). An existing interval loaded at startup can also be retained.

### Environment variables

| Variable | Default | Description |
| --- | --- | --- |
| `CISCOPILOT_MONITOR_INTERVAL` | Saved setting, or `30` | Overrides the monitoring interval at startup and when configuration is reloaded from disk. Valid values are 1 through 31,536,000 seconds. |
| `CISCOPILOT_MAX_CONNECTIONS` | Number of configured devices | Limits simultaneous SSH connections across discovery, monitoring, diagnostics, and backups. Valid values are 1 through 1024. |
| `CISCOPILOT_WORKERS` | Available CPU threads | Sets the number of worker threads in the Tokio runtime. Valid values are 1 through 1024. |

Invalid environment values are ignored in favor of the default.

Example:

```bash
CISCOPILOT_MONITOR_INTERVAL=60 \
CISCOPILOT_MAX_CONNECTIONS=20 \
CISCOPILOT_WORKERS=8 \
cargo run --release
```

By default, the connection capacity grows when new devices are added, allowing all devices to be scanned together. Setting `CISCOPILOT_MAX_CONNECTIONS` keeps a fixed limit.

## Running the Application

### Desktop application

```bash
cargo run
```

The window opens at 1400 × 900 and supports a minimum size of 1000 × 650.

### Headless monitoring

```bash
cargo run -- --headless
```

Runs discovery at startup and continues monitoring at the configured interval. Press `Ctrl+C` to stop and save monitoring state.

### Single run

```bash
cargo run -- --once
```

Runs discovery and one monitoring cycle, saves the results, and exits. This mode is useful for scheduled tasks. An unreachable individual device is recorded as offline; the process returns an error if a discovery or monitoring service itself fails.

### Release binary and help

```bash
./target/release/ciscopilot
./target/release/ciscopilot --headless
./target/release/ciscopilot --once
./target/release/ciscopilot --help
```

Example cron entry that collects network data every hour:

```cron
0 * * * * cd /path/to/ciscopilot && ./target/release/ciscopilot --once >> logs/cron.log 2>&1
```

Avoid running multiple CiscoPilot instances in the same directory because they share the same configuration and log files.

## User Guide

The left sidebar contains ten pages. The header provides **Discover Network**, **Monitor Now**, and a theme switch. The footer shows discovery status and the time of the last monitoring cycle. Notifications and errors appear at the top of the current page.

### Overview

The Overview page is the starting screen. It shows:

- The number of managed devices, online devices, active interfaces, and DHCP clients.
- A chart of device availability for the most recent 60 monitoring cycles. Hover over a bar to see the cycle time, device counts, and duration. This chart history is kept for the current session.
- Devices that are offline or have interfaces down.
- Unmanaged neighbors detected through CDP.
- A summary of network devices and the six most recent events.
- Quick actions for adding devices, opening the map, running diagnostics, managing backups, and exporting reports.

### Network Topology

The map arranges devices in rows according to their distance from the root device. Devices that are disconnected from the root appear on a separate row.

| Action | Result |
| --- | --- |
| Click a device | Opens its details in the right-hand panel. |
| Click empty map space | Clears the selected device. |
| Drag a device | Moves that device on the map. |
| Drag the background | Pans the map. |
| Scroll over the map | Zooms in or out around the pointer. |
| Use `+` and `−` | Changes the zoom level. |
| **Reset view** | Restores the default zoom, position, and device layout. |
| Search field | Highlights devices matching a name or IP address. |
| **Link labels** | Shows or hides the interface names on connections. |
| **DHCP clients** | Shows or hides DHCP clients beneath their routers. |
| **Reload saved map** | Reads the topology again, preferring live data when available. |

The details panel shows connection information, interface availability, and errors. From there you can open the device's interfaces, monitoring report, diagnostic console, or backups, and you can edit or remove the device.

### Devices

The Devices page lists the inventory with each device's address, type, status, health, and interface counts. Search by name, address, or type, and filter by online or offline status.

**To add a device:**

1. Click **Add Device**.
2. Enter a unique name, IP address or hostname, SSH port, username, and password.
3. Click **Save Device**.

**To edit a device:**

1. Click **Edit** in the device row, or select the device and click **Edit Device**.
2. Change the required fields.
3. Leave the password field blank to retain the existing password, or enter a new one.
4. Click **Save Device**.

**To remove a device:**

1. Select the device.
2. Click **Remove** in the details panel.
3. Confirm the removal.

Removing a device removes it from the inventory and retains its existing configuration backups. Saving or removing a device updates `devices.json` and triggers discovery and monitoring.

### Interfaces

The Interfaces page displays every collected interface with its device, IP address, administrative or link status, line protocol, and data freshness.

You can search across these fields, select a single device, and filter by:

- **All**
- **Up**: both status and protocol are `up`.
- **Down**: status or protocol is something other than `up`.
- **No IP**: the address is `unassigned`.

The **Data** column indicates whether the information is live, saved from a previous session, or the last known data from a device that is now offline. Click a device name to open it in the inventory.

### Monitoring

The Monitoring page shows the status, health, interface counts, and last check time for each device.

- **Run Now** starts a monitoring cycle immediately.
- **Pause Automatic Monitoring** pauses scheduled cycles. Manual cycles remain available.
- **Resume Automatic Monitoring** resumes scheduling and starts a cycle.
- Select a device to view its report and health issues.
- Use the **Output** selector to view the full report or the output of one command.
- **Copy output** copies the displayed output to the clipboard.

If a device becomes unreachable, CiscoPilot displays the error and retains the last successful output.

### Events

Events are generated by comparing interface data between successful monitoring cycles. The first successful collection for a device creates a baseline.

| Event | Meaning |
| --- | --- |
| `INTERFACE_UP` | An interface changed from down to fully operational. |
| `INTERFACE_DOWN` | A fully operational interface stopped being fully operational. |
| `IP_CHANGED` | An interface's IP address changed. |

Search events, filter by device or event type, and choose newest-first or oldest-first ordering. **Export CSV** saves the currently filtered events to `logs/monitor/events_<timestamp>.csv`.

### Command Console

1. Select one or more target devices, or click **Select all**.
2. Choose a preset or enter a command.
3. Click **Run Command**, or press Enter in the command field.

Presets are available for interfaces, routes, CDP neighbors, version information, DHCP bindings, ARP, and logs.

Examples:

```text
show ip interface brief
show ip route
show running-config | include hostname
show interfaces | section GigabitEthernet0/0
ping 192.168.1.2
traceroute 192.168.1.3
```

The console and the Settings command editor accept a single command beginning with `show`, `ping`, or `traceroute`. Supported output filters are `include`, `exclude`, `begin`, `section`, `count`, and `format`. Multiple lines, semicolons, and output redirection are rejected.

Each device's result shows its output or error and the elapsed time. You can filter output lines, copy individual results or all results, and revisit recent sessions. Up to 20 recent diagnostic and backup jobs are retained in memory.

**Cancel operations** cancels all running diagnostic and backup jobs. Only one diagnostic job and one backup job can run at the same time, although one of each type can run together.

### Configuration Backups

1. Select devices and click **Back Up Selected**, or click **Back Up All Devices**.
2. CiscoPilot runs `show running-config` on the selected devices in parallel.
3. Filter the saved backups by device and click **View** to inspect a configuration.

To compare configurations, click **Compare with previous**, or open a backup and choose another backup from the **Compare with** menu. Added lines and removed lines are highlighted. Enable **Changes only** to hide unchanged lines. You can also search within a configuration and copy it to the clipboard.

Backups remain on disk across restarts. The backup viewer is read-only; restoring a configuration must be done separately on the router.

### DHCP Clients

This page lists DHCP leases collected during discovery. It shows the total number of leases, DHCP servers, and unique client MAC addresses.

Search by IP address, MAC address, server, or lease, or filter by DHCP server. **Refresh DHCP Clients** runs discovery again. **Copy as CSV** copies the filtered leases to the clipboard.

### Settings

The Settings page lets you:

- Change the monitoring interval using a custom value or a preset of 15 seconds, 30 seconds, 1 minute, or 5 minutes.
- Select the topology root device. Changing the root triggers a new discovery.
- Choose the dark or light theme.
- Add, edit, enable, disable, and remove automatic monitoring commands.
- Export HTML and JSON network reports.
- Reload configuration files after editing them manually.
- Pause or resume automatic monitoring.

Click **Save Preferences** or **Save Commands** to apply edits in the corresponding section. **Reload Configuration from Disk** discards unsaved settings and command edits.

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+1` | Overview |
| `Ctrl+2` | Network Topology |
| `Ctrl+3` | Devices |
| `Ctrl+4` | Interfaces |
| `Ctrl+5` | Monitoring |
| `Ctrl+6` | Events |
| `Ctrl+7` | Command Console |
| `Ctrl+8` | Configuration Backups |
| `Ctrl+9` | DHCP Clients |
| `Ctrl+0` | Settings |
| `F5` | Rediscover the network |
| `Enter` | Run the command when the console command field is focused |
| `Esc` | Close the device editor or removal dialog when no save is pending |
| `Ctrl+C` | Stop the application from the terminal and save monitoring state |

On macOS, the page shortcuts use the platform's command modifier as handled by egui.

## How Discovery and Monitoring Work

### Startup

1. CiscoPilot creates the required log directories and loads the inventory, commands, settings, and saved monitoring state.
2. The GUI displays previously saved data while new data is collected.
3. Discovery starts a task for every configured device in parallel.
4. The initial session to each device collects CDP neighbors, DHCP bindings, and enabled monitoring commands together. The first monitoring cycle reuses these results.
5. Subsequent monitoring cycles run automatically. Discovery runs again when requested or when the inventory or topology root changes.

### Topology construction

CiscoPilot matches each CDP neighbor to the inventory by IP address first, then by device name. It removes duplicate links reported from opposite ends of the same connection. Neighbors that are absent from the inventory are listed as unmanaged neighbors; CiscoPilot connects only to devices in the inventory.

The topology is published progressively as devices respond, so the GUI updates before the entire scan finishes.

### SSH sessions

Each session opens an interactive shell and sends:

```text
terminal length 0
terminal width 512
```

These commands disable paging and set a wide terminal for that session. CiscoPilot then sends the requested commands and reads until it detects a router prompt ending in `#` or `>`.

| Limit | Value |
| --- | --- |
| TCP connection timeout | 10 seconds |
| SSH operation or prompt timeout | 60 seconds |
| Maximum output read while waiting for a prompt | 10 MB |
| Simultaneous sessions to the same host and port | 1 |

A per-device lock serializes sessions to the same router to avoid exhausting its VTY lines. Different routers are processed concurrently.

### Interface health

An interface is considered up when both its status and protocol are `up`.

| Health | Condition |
| --- | --- |
| `HEALTHY` | All collected interfaces are up. |
| `WARNING` | Some interfaces are up and some are down. |
| `CRITICAL` | Interfaces were collected and all are down. |
| `UNKNOWN` | No interfaces were collected. |

The health report also lists interfaces without an assigned IP address.

## Generated Files

```text
logs/
├── <device>.log
├── <device>_error.log
├── health/
│   └── <device>_health.json
├── monitor/
│   ├── state.json
│   ├── events.json
│   └── events_<timestamp>.csv
├── topology/
│   └── network_topology.json
├── backups/
│   └── <device>_<timestamp>.json
└── reports/
    ├── network_<timestamp>.html
    └── network_<timestamp>.json
```

| Path | Contents |
| --- | --- |
| `logs/<device>.log` | Latest successful monitoring output for the device. |
| `logs/<device>_error.log` | Latest monitoring error. Removed after a successful monitoring cycle. |
| `logs/health/<device>_health.json` | Latest interface health analysis. |
| `logs/monitor/state.json` | Interface baseline used to detect changes across restarts. |
| `logs/monitor/events.json` | Persistent history of interface and IP address changes. |
| `logs/monitor/events_<timestamp>.csv` | Exported events matching the filters selected on the Events page. |
| `logs/topology/network_topology.json` | Latest discovered topology, links, unmanaged neighbors, and DHCP clients. |
| `logs/backups/` | Saved running configurations with device name, host, and timestamp. |
| `logs/reports/` | Exported network reports. |

Device names are converted to safe filenames by replacing characters other than ASCII letters, digits, hyphens, and underscores with underscores.

HTML reports contain device status, interface health, interface details, connections, and DHCP clients. JSON reports contain device status, the topology, and recorded events. Neither report includes the inventory's SSH usernames or passwords.

CiscoPilot writes files atomically by writing to a temporary file and renaming it into place.

## Architecture

```mermaid
flowchart TD
    GUI[Desktop GUI - eframe / egui] <--> Shared[Shared state and notifications]
    Backend[Tokio multithreaded runtime] <--> Shared
    Backend --> Discovery[Parallel discovery]
    Backend --> Monitoring[Periodic monitoring]
    Backend --> Management[Inventory, diagnostics, backups, settings]
    Discovery --> SSH[SSH connection manager]
    Monitoring --> SSH
    Management --> SSH
    SSH --> Routers[Cisco IOS devices]
    Backend --> Storage[Background file storage]
```

- The desktop interface runs on the main thread. The backend runs on a separate thread hosting a multithreaded Tokio runtime.
- libssh2 operates in nonblocking mode and is integrated with Tokio TCP readiness, allowing SSH tasks to wait without blocking worker threads.
- Each device operation is an asynchronous task. A global semaphore limits concurrent SSH connections.
- Monitoring output is processed by parallel blocking tasks, limited by the number of available CPU threads.
- File operations and other blocking work run outside the asynchronous worker threads.
- The backend publishes shared snapshots to the GUI and requests a repaint when data changes.
- Closing the window or pressing `Ctrl+C` requests shutdown and saves the monitoring state.

## Project Structure

```text
ciscopilot/
├── .cargo/
│   └── config.toml          # Use system libssh2 through pkg-config
├── Cargo.toml               # Package metadata and dependencies
├── Cargo.lock               # Locked dependency versions
├── devices.json             # Device inventory
├── commands.json            # Monitoring command configuration
├── settings.json            # Saved preferences (created when needed)
├── logs/                    # Collected data, backups, and reports
└── src/
    ├── main.rs              # Entry point, CLI modes, backend coordination
    ├── management.rs        # Inventory editing, settings, jobs, backups, reports
    ├── storage.rs           # Background operations and atomic file writes
    ├── analyzer/
    │   └── health.rs        # Interface health analysis
    ├── config/
    │   ├── devices.rs       # Device inventory model and loading
    │   └── commands.rs      # Monitoring command model and loading
    ├── gui/
    │   ├── app.rs           # Main window, navigation, topology page
    │   ├── pages.rs         # Devices, Interfaces, Monitoring, Events
    │   ├── advanced.rs      # Overview, Console, Backups, DHCP, Settings
    │   ├── state.rs         # State shared between GUI and backend
    │   ├── theme.rs         # Dark and light themes and shared UI elements
    │   └── topology_view.rs # Interactive topology rendering
    ├── monitor/
    │   ├── state.rs         # Interface change detection
    │   └── events.rs        # Event model and persistence
    ├── network/
    │   ├── batch.rs         # Parallel execution and connection limits
    │   └── ssh.rs           # Asynchronous SSH sessions
    ├── parser/
    │   ├── cdp.rs           # CDP neighbor parser
    │   ├── dhcp.rs          # DHCP binding parser
    │   └── interfaces.rs    # Interface table parser
    └── topology/
        ├── models.rs        # Topology data structures
        ├── discovery.rs     # Discovery module
        └── recursive.rs     # Parallel device discovery and topology building
```

## Development and Testing

Run all tests:

```bash
cargo test --locked
```

Run a specific test:

```bash
cargo test --locked navigation_tabs_show_their_features
```

Check formatting and static analysis:

```bash
cargo fmt
cargo fmt --check
cargo clippy --all-targets
```

The test suite covers SSH prompt detection, cancellation of unresponsive SSH connections, command validation, configuration comparison, monitoring output extraction, inventory dialogs, navigation, diagnostics, backups, and rendering all pages in both themes. GUI tests use headless egui contexts and do not require real routers.

Starting the application itself connects to the devices listed in `devices.json`. To test against a separate environment, launch the binary from another directory containing test versions of `devices.json` and `commands.json`.

## Security

- `devices.json` stores SSH passwords in plaintext. Restrict access to this file:

  ```bash
  chmod 600 devices.json
  ```

- On Unix, inventory files saved by the GUI and configuration backups are written with owner-only permissions (`600`).
- Running configurations can contain passwords, keys, SNMP communities, and other sensitive information. Monitoring logs and reports can also contain sensitive network details.
- The repository currently tracks `devices.json` and some files under `logs/`. Before publishing or sharing a fork, replace real credentials and review these files. To stop tracking them in your own repository:

  ```bash
  git rm --cached devices.json
  git rm -r --cached logs
  ```

  Then add the following entries to `.gitignore`:

  ```gitignore
  /devices.json
  /logs/
  ```

  Removing files from the current Git index does not remove them from earlier commits. Rotate any credentials that have already been exposed.
- CiscoPilot currently does not verify or store SSH server host keys. Use it on a trusted management network.
- Use dedicated device accounts with the privileges required for monitoring.

## Troubleshooting

| Problem | What to check |
| --- | --- |
| Build fails because libssh2 cannot be found | Install libssh2 development packages and `pkg-config`, then run `pkg-config --modversion libssh2`. |
| `Failed to load devices.json` or `Failed to read commands.json` | Run CiscoPilot from the directory containing both files and verify that the JSON is valid. |
| `Invalid settings.json` | Correct the JSON syntax or remove `settings.json` to restore default settings. |
| TCP connection timed out or connection refused | Check the device address, routing, firewall rules, SSH service, and configured port. |
| SSH handshake failed | Verify that SSH is enabled and that the router supports a compatible key exchange algorithm. |
| SSH password authentication failed | Check the username and password, local authentication, and VTY configuration. |
| Timed out waiting for router prompt | Ensure the account reaches a prompt ending in `#` or `>`. Commands that require interactive input can prevent completion. |
| No topology links appear | Enable CDP, check the output of `show cdp neighbors detail`, and confirm that neighbors advertise an IPv4 management address. |
| A neighbor appears as unmanaged | Add that neighbor to the inventory. |
| Interfaces page is empty | Enable `show ip interface brief` in Settings and click **Monitor Now**. |
| DHCP Clients page is empty | Check whether the router serves DHCP and returns entries for `show ip dhcp binding`, then refresh discovery. |
| Backup fails | Confirm that the account can read the full running configuration without entering an enable prompt. |
| Monitoring interval differs from saved settings | Check whether `CISCOPILOT_MONITOR_INTERVAL` is set. |
| A device remains offline | Open its details or monitoring report and inspect `logs/<device>_error.log`. |

Validate configuration files with Python:

```bash
python3 -m json.tool devices.json > /dev/null
python3 -m json.tool commands.json > /dev/null
```

## Current Limitations

- Designed for Cisco IOS command output and password-based SSH authentication.
- SSH key authentication, Telnet, SNMP, NETCONF, and RESTCONF are not implemented.
- Topology discovery uses CDP and includes only configured devices as managed nodes.
- CDP and DHCP parsing focus on IPv4 information.
- Backups can be viewed and compared; the application does not push or restore configurations.
- Topology discovery is performed at startup and on demand, while monitoring repeats automatically.
