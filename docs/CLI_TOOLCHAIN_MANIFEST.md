# 外部开源 CLI 工具链清单

**简体中文** | [English](CLI_TOOLCHAIN_MANIFEST.en.md)

PlayStation 万能转换姬 2.0 不重写底层光盘与封包编解码器，核心重型转换、校验与补丁应用均通过 `src-tauri/src/core/cli_commands.rs` 调用 `./bin/` 目录下的 3 个外部开源 CLI 工具完成。

## 核心外部 CLI 工具

| 平台 | 工具文件名 | 建议放置路径 | 验证版本与职责 | 上游开源仓库 |
| :--- | :--- | :--- | :--- | :--- |
| **PS1 / PS2 / PSP** | `chdman.exe` | `bin/chdman.exe` | **MAME 0.289**：`createcd` / `createdvd`（含 PSP `-hs 2048`）、`extractcd` / `extractdvd` 与 `verify` 校验 | [mamedev/mame](https://github.com/mamedev/mame/releases) |
| **PS1 / PS2 / PSP / PS3** | `rom-converto.exe` | `bin/rom-converto.exe` | **v0.28.0**：`psx to-pbp`（含多碟与自定义封面）、`cso`/`zso` 压缩解压校验、`cue merge`/`to-iso`、`psp to-iso`、`ps3 decrypt`、`patch apply` | [DevYukine/rom-converto](https://github.com/DevYukine/rom-converto) |
| **PS3** | `makeps3iso.exe` | `bin/makeps3iso.exe` | **ps3iso-utils**：带 `-p0` 机器进度输出，将 PS3 JB 文件夹一键封装为明文解密 ISO | [bucanero/ps3iso-utils](https://github.com/bucanero/ps3iso-utils) |

> [!NOTE]
> `runtime.rs::resolve_tool` 优先查找可执行文件同级 `./bin/` 下的外部工具；若你自行使用 `scripts/build.ps1 -EmbedTools` 构建了内嵌工具包的单文件便携版，外置 `./bin/` 仍拥有更高优先级，方便随时独立升级单个 CLI。

## 可选密钥文件说明（严禁打包或提交）

- **PS3 加密 ISO 解密**：可将合法的 `.dkey` 文件放在加密镜像同目录，或在软件右上角「设置」中手动指定 `.dkey` / `.key` / `ps3_disc.keys` 路径。本仓库不包含任何密钥或密钥数据库。

## 许可隔离说明

上述外部工具各自归属其上游开源项目并遵循其原有许可证，**不包含**在本仓库内，也不受本仓库根目录 `MITNC-1.1` 协议重新授权。
