# Konserve

A simple GUI backup utility for Windows, designed to help you **back up** important folders or files and **restore them** later—even on a different machine or user account.

> ✔ Portable backups with timestamped `.tar` archives  
> ✔ Embedded build-time fingerprint  
> ✔ Template support  
> ✔ Partial restore with visual tree selection & progress  
> ✔ Smart path correction across Windows users  
> ✔ Conflict resolution on restore (Prompt, Overwrite, Skip, Rename)  
> ✔ App conflict detection before backup  
> ✔ Crash logging and verbose debug output  

**Roadmap:** [See what's planned for v0.2.0 →](https://github.com/konnatoad/Konserve/wiki/Roadmap)

---

## Features

- **Select multiple folders and files** to include in a backup
- **Create timestamped `.tar` archives** with embedded path data; the optional "Compress backups" setting writes `.tar.gz` with a selectable level (Fast, Normal, Maximum)
- **Embedded fingerprint** (via build script) in every backup for traceability
- **Restore entire backups** or selectively restore individual items
- **Preview and toggle restore items** using a collapsible folder tree
- **Progress bars & spinners** show pack/unpack progress in real time
- **Save/Load/Edit templates** (`.json`) to re-use backup selections
- **Auto-adjust file paths** when restoring to a new user account
- **Conflict resolution** — choose how to handle existing files on restore (Prompt, Overwrite, Skip, Rename)
- **App conflict detection** — detects apps that may lock files before backup, offering to close them or skip locked files
- **Verbose logging** — optional debug log for troubleshooting
- **Crash logging** — errors and panics are written to `konserve-crash.log` next to the exe
- **Backup name modes** — timestamp-based or fixed custom name
- **Friendly GUI** built with [egui](https://github.com/emilk/egui)

---

## UI Preview

| Backup | Template | Restore |
|--------|----------|---------|
| ![image](https://github.com/user-attachments/assets/778d4407-439c-43df-9857-df10717fcd6d) | ![template](https://github.com/user-attachments/assets/88896958-6b62-453f-973a-81744626b53d) | ![image](https://github.com/user-attachments/assets/6315f889-d01c-450d-a36c-fafbe47e1f6e) |

---

## Backup Format

Each backup:
- Is saved as a plain `.tar` file by default. With "Compress backups" on, it is saved as `.tar.gz` at the chosen level (Fast, Normal, Maximum). Both formats restore:
  ```
  backup_YYYY-MM-DD_HH-MM-SS.tar
  ```
- Includes a `fingerprint.txt` file with:
  - A unique fingerprint ID (configured via `.env` or embedded at build time)
  - The original source paths for every backed-up file/folder

---

## Template System

Save your folder/file selection as a `.json` template to:
- Quickly re-select common paths for future backups
- Manually edit or review the list in-app
- Load templates even when some paths are missing (skips safely)

---

## Path Correction

Restoring to a different user account? No problem.  
The tool auto-adjusts Windows-style paths like:

```
C:\Users\Alice\Documents → C:\Users\Bob\Documents
```

This allows seamless migration between machines or profiles.

---

## Building

### Prerequisites

- Rust (2024 edition toolchain): [Install Rust](https://rustup.rs)
- A Windows machine (or cross-compile target)
- (Optional) `.env` file with a custom fingerprint:
  ```env
  FINGERPRINT=MyMachine123
  ```

### Build

```bash
cargo build --release
```

Your executable will be:

```
target/release/Konserve.exe
```

---

# Credits

*Maintained and developed by [@konnatoad](https://github.com/konnatoad)*

Special thanks to [@seshues](https://github.com/seshues) for feedback, ideas and input.

---

## Documentation

See the full documentation in the [GitHub Wiki](https://github.com/konnatoad/Konserve/wiki).
