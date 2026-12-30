# External Open-Source CLI Toolchain Manifest

[简体中文](CLI_TOOLCHAIN_MANIFEST.md) | **English**

PlayStation Universal Converter 2.0 does not re-implement low-level disc or container codecs. Heavy conversions, verification, and patch application are executed by calling 3 external open-source CLI binaries under `./bin/` from `src-tauri/src/core/cli_commands.rs`.

## Core External CLI Binaries

| Platforms | Binary Name | Placement Path | Version & Responsibilities | Upstream Repository |
| :--- | :--- | :--- | :--- | :--- |
| **PS1 / PS2 / PSP** | `chdman.exe` | `bin/chdman.exe` | **MAME 0.289**: `createcd` / `createdvd` (incl. PSP `-hs 2048`), `extractcd` / `extractdvd`, and `verify` | [mamedev/mame](https://github.com/mamedev/mame/releases) |
| **PS1 / PS2 / PSP / PS3** | `rom-converto.exe` | `bin/rom-converto.exe` | **v0.28.0**: `psx to-pbp` (multi-disc & custom art), `cso`/`zso` compress/decompress/verify, `cue merge`/`to-iso`, `psp to-iso`, `ps3 decrypt`, `patch apply` | [DevYukine/rom-converto](https://github.com/DevYukine/rom-converto) |
| **PS3** | `makeps3iso.exe` | `bin/makeps3iso.exe` | **ps3iso-utils**: Uses `-p0` machine-readable progress to pack PS3 JB folders into plain decrypted ISOs | [bucanero/ps3iso-utils](https://github.com/bucanero/ps3iso-utils) |

> [!NOTE]
> `runtime.rs::resolve_tool` always prefers binaries in `./bin/` beside the executable. Even when built with `scripts/build.ps1 -EmbedTools`, placing newer tools under `./bin/` overrides the embedded copy.

## Optional Key Files (Never Bundled or Committed)

- **PS3 Encrypted ISO Decryption**: Place a legitimate `.dkey` beside the encrypted ISO, or select a `.dkey` / `.key` / `ps3_disc.keys` file in the in-app **Settings** drawer. This repository includes zero keys or key databases.

## License Isolation

The external binaries listed above belong to their respective upstream open-source projects and remain under their original licenses. They are **not** bundled in this repository and are **not** relicensed under this repository's root `MITNC-1.1` license.
