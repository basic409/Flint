# Flint 发版指南

[English](../RELEASING.md) &nbsp;|&nbsp; **简体中文**

## 发版演练

手动运行 [Release 工作流](../../.github/workflows/release.yml)，填写 `1.2.3` 或
`1.2.3-rc.1` 这样的语义化版本号。版本号不带前缀 `v`，最长 64 个字符。
桌面更新器要求主版本号、次版本号和修订号均在 64 位无符号整数范围内。
手动运行会构建、校验并保存 Actions 产物。只有推送 `v1.2.3` 这样的标签才会发布
GitHub Release。`v1.2.3-rc.1` 这样的标签会生成预发布版本。

版本号通过检查后，Windows、Linux 和 macOS 各自独立构建。
三个平台的构建和清单校验都通过后才能发布。只有发布作业能写入仓库内容。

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

演练时，将 `release-windows-x64`、`release-linux-x86_64`、`release-macos-arm64`
和 `release-manifests` 分别解压到独立目录。把表中的五个发布文件和
`release-manifests` 中的汇总文件 `SHA256SUMS.txt` 复制到一个空目录。
在该目录按系统选择一条命令，确认五个文件的名称与表格一致，且全部通过校验。

```bash
sha256sum -c SHA256SUMS.txt      # Linux
shasum -a 256 -c SHA256SUMS.txt  # macOS
```

在 Windows 上，使用下文的 Python 命令核验全部五个发布文件。若只核验一个文件，
请将示例文件名替换为准确的发布文件名，并在 PowerShell 中任选一条命令计算摘要。

```powershell
$file = 'Flint-v1.2.3-rc.1-windows-x64.zip'
(Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
certutil -hashfile $file SHA256
```

将十六进制摘要与发布清单中同名文件的摘要逐一比对，忽略字母大小写和字节之间的空格。
这两条命令只计算单个文件的摘要。请保留原始清单用于完整核验。

若文件缺失或校验和不符，先核对版本号，重新运行对应平台的构建并复验，再发布。

## 离线预检

从仓库根目录运行，使用 Python 3.10 或更高版本，准备 PyYAML 或 Ruby 解析 YAML。暂存测试还需要 Bash 和常用 Unix 工具，Windows 可用 Git Bash。

```bash
python scripts/check-docs.py
python scripts/check-packaging-templates.py
python -m unittest discover -s scripts -p "test_*.py" -v
```

文档检查会核对本地锚点、语言互链和双语章节。打包检查会在内存替换占位符前后分别校验三种清单模板，也会核对 Windows 安装器、Linux 启动入口、macOS 应用元数据和预期目录布局。检查本机构建产物时请参阅[桌面端构建指南](CROSS_PLATFORM_BUILD.md#桌面包检查)。

## 本地生成和验证清单

本地构建时，把已核验的四个 Windows 和 Unix 发布文件复制到空的 `dist/` 目录。
在仓库根目录运行以下命令，将 `1.2.3-rc.1` 换成不带 `v` 前缀的版本号。最后一条命令需要 Ruby。

```bash
python -m unittest packaging/test_packaging.py -v
python packaging/render-manifests.py --dry-run
python packaging/release-checksums.py --version 1.2.3-rc.1
python packaging/release-checksums.py --version 1.2.3-rc.1 --verify
python packaging/render-manifests.py --version 1.2.3-rc.1 \
  --checksums-file dist/SHA256SUMS.txt --output-dir dist/manifests --verify-output
ruby -c dist/manifests/homebrew/flint.rb
```

将生成的清单打包，加入第五项校验和并复核全部五个文件。

```bash
(cd dist/manifests && python -m zipfile -c ../Flint-v1.2.3-rc.1-manifests.zip winget scoop homebrew)
python packaging/release-checksums.py --version 1.2.3-rc.1 --include-manifests
python packaging/release-checksums.py --version 1.2.3-rc.1 --include-manifests --verify
```

核验下载的发布包时，使用随版本发布的 `SHA256SUMS.txt`，只运行最后一条校验命令。
可通过 `--artifact-dir` 指定其他目录。校验时会核对清单中的完整文件名集合，逐个计算文件摘要。
生成时按文件名排序，拒绝缺失文件、空文件和链接，也不会覆盖有冲突的清单。新构建请使用空目录。

`--dry-run` 只做检查，不写入文件。
每行依次写入 64 个十六进制字符、两个空格和一个顶层文件名。生成器使用小写摘要、ASCII 编码和 LF 换行。
Python 校验工具和渲染器也接受大写摘要、CRLF 换行、二进制标记（一个空格和 `*`）、
可选的 `./` 前缀，以及带 BOM 的 UTF-8 或 UTF-16LE 文件。
请直接使用本地路径，避免目录链接和上级目录跳转。渲染器从清单读取摘要，请先核验下载的文件。

渲染器会检查语法、版本号、下载地址、校验和与残留占位符。
使用 `--verify-output` 时，若三个清单子目录里有多余文件，渲染器会报错。
写入后还会逐一回读核对。工作流另用 Ruby 检查配方语法。
工作流把三份 Winget YAML 文档合并到一个文件中供复核。
如需分别生成版本、语言和安装器文件，请给渲染命令加上 `--split-winget`，并使用新的输出目录。
工作流不会向包管理器发布清单。

旧参数 `--checksums` 仍可作为 `--checksums-file` 的别名使用。如需覆盖某一项，可通过 `--windows-installer-sha256`、
`--windows-zip-sha256`、`--linux-cli-sha256` 或 `--macos-cli-sha256` 指定独立核验过的摘要。
