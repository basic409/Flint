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

把已校验的文件放进 `dist/`，在仓库根目录运行以下命令。最后一条命令需要 Ruby。

```bash
python -m unittest packaging/test_packaging.py -v
python packaging/render-manifests.py --dry-run
python packaging/render-manifests.py --version 1.2.3-rc.1 \
  --checksums-file dist/SHA256SUMS.txt --output-dir dist/manifests --verify-output
ruby -c dist/manifests/homebrew/flint.rb
```

`--dry-run` 只做检查，不写入文件。上例使用 `1.2.3-rc.1` 对应的汇总校验文件。
每行依次写入 64 个十六进制字符、两个空格和一个顶层文件名。渲染器也接受二进制标记
（一个空格和 `*`）及可选的 `./` 前缀。渲染器从清单读取摘要，请先核验下载的文件。

渲染器会检查语法、版本号、下载地址、校验和与残留占位符。
使用 `--verify-output` 时，若三个清单子目录里有多余文件，渲染器会报错。
写入后还会逐一回读核对。工作流另用 Ruby 检查配方语法。
Winget 文件含三份供复核的 YAML 文档，提交给 Winget 前需拆成三个文件。
工作流不会向包管理器发布清单。

旧参数 `--checksums` 仍可作为 `--checksums-file` 的别名使用。如需覆盖某一项，可通过 `--windows-installer-sha256`、
`--windows-zip-sha256`、`--linux-cli-sha256` 或 `--macos-cli-sha256` 指定独立核验过的摘要。
