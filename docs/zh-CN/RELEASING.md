# Flint 发版指南

[English](../RELEASING.md) &nbsp;|&nbsp; **简体中文**

## 发版演练

手动运行 [Release 工作流](../../.github/workflows/release.yml)，填写 `1.2.3` 或
`1.2.3-rc.1` 这样的语义化版本号。版本号不带前缀 `v`，最长 64 个字符。
手动运行会构建、校验并保存 Actions 产物。只有推送 `v1.2.3` 这样的标签才会发布
GitHub Release。`v1.2.3-rc.1` 这样的标签会生成预发布版本。

## 核对发布文件

将 `<version>` 换成不带 `v` 的版本号。文件名区分大小写。

| 发布文件 | 内容 |
| --- | --- |
| `Flint-v<version>-windows-x64-setup.exe` | Winget 使用的 NSIS 安装包，按用户安装 |
| `Flint-v<version>-windows-x64.zip` | Scoop 使用的便携包，含桌面程序、守护进程和 CLI |
| `Flint-v<version>-linux-x86_64-cli.tar.gz` | Linux 守护进程、CLI、安装脚本和文档 |
| `Flint-v<version>-macos-arm64-cli.tar.gz` | Apple 芯片版守护进程、CLI、安装脚本和文档 |
| `Flint-v<version>-manifests.zip` | Winget YAML、Scoop JSON 和 Homebrew 配方 |
| `SHA256SUMS.txt` | 上述五个文件的 SHA256 校验和 |

Homebrew 根据系统选择对应的 CLI 归档。没有 Linux 桌面构建时，工作流用 `--dry-run`
检查 Debian 和 AppDir 目录结构。若已有 Linux 桌面构建，打包结果会单独保存为
`linux-desktop-review` 供复核。发布附件不含 Linux 桌面包或 macOS DMG。

演练时，将四份 `release-*` Actions 产物解压到同一目录，使用 `release-manifests`
中的汇总文件 `SHA256SUMS.txt`。在该目录按系统选择一条命令，确认五个文件全部通过校验。

```bash
sha256sum -c SHA256SUMS.txt      # Linux
shasum -a 256 -c SHA256SUMS.txt  # macOS
```

若文件缺失或校验和不符，先核对版本号，重新运行对应平台的构建并复验，再发布。

## 本地生成和验证清单

使用 Python 3.10 或更高版本，并准备 PyYAML 或 Ruby 来解析 YAML。最后一条命令需要 Ruby。
把已校验的文件放进 `dist/`，在仓库根目录运行以下命令。

```bash
python -m unittest packaging/test_packaging.py -v
python packaging/render-manifests.py --dry-run
python packaging/render-manifests.py --version 1.2.3-rc.1 \
  --checksums-file dist/SHA256SUMS.txt --output-dir dist/manifests --verify-output
ruby -c dist/manifests/homebrew/flint.rb
```

干跑不会写入文件。渲染器会检查语法、版本号、下载地址、校验和与残留占位符。
`--verify-output` 还会回读核对生成的文件。工作流另用 Ruby 检查配方语法。
`winget/`、`scoop/` 和 `homebrew/` 下的清单供发布前复核，提交到各包管理器需单独进行。

旧参数 `--checksums` 仍可用。如需覆盖某一项，可通过 `--windows-installer-sha256`、
`--windows-zip-sha256`、`--linux-cli-sha256` 或 `--macos-cli-sha256` 指定独立核验过的摘要。
