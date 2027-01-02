# 构建 Linux 和 macOS 桌面端

[English](../CROSS_PLATFORM_BUILD.md) | **简体中文**

在目标系统上构建本地开发版本。使用 Flutter 3.50.4、Dart 3.14.4、`rust-toolchain.toml` 指定的 Rust 工具链和 Git。以下命令从仓库根目录开始执行，要求本机已缓存 Flutter 引擎、Dart 包和 Cargo 依赖。

## Linux

需要 Clang、CMake 3.13 或更高版本、Ninja、pkg-config 和 GTK 3 开发头文件。Debian 和 Ubuntu 对应的 GTK 包为 `libgtk-3-dev`。使用系统密钥环时，桌面会话需提供 Secret Service。

```sh
cd apps/desktop
flutter pub get --offline
flutter build linux --no-pub --release
./build/linux/x64/release/bundle/flint
```

arm64 构建请将路径中的 `x64` 换成 `arm64`。CMake 会调用 Cargo 构建发布版 daemon，并将其安装到应用目录。移动时请一并保留 `flint`、`flint-daemon`、`lib/` 和 `data/`。目录选择器优先使用 GTK 原生接口，不可用时回退到 GTK 对话框。

## macOS

需要 macOS 12 或更高版本、Xcode、命令行工具和 Swift Package Manager。请在 Xcode 构建脚本能找到 Cargo 的终端中执行 Flutter 命令。Runner 会将本机架构的 daemon 安装到 `Contents/MacOS`，并在启用代码签名时为其签名。为与 CLI 共用当前用户的服务，本地版本未启用 App Sandbox。仅 Debug 申请 JIT 权限，Profile 和 Release 共用空的发布权限清单。发布签名和公证需单独完成。

```sh
cd apps/desktop
flutter pub get --offline
plutil -lint macos/Runner/Info.plist macos/Runner/*.entitlements
flutter build macos --no-pub --release
open build/macos/Build/Products/Release/flint.app
```

## 验证

在 `apps/desktop` 目录执行以下命令。Windows 可检查工程文件和通道名称，验证 Flutter 界面行为，并用内存模拟的套接字测试帧编解码、超时和断连。绑定真实 Unix 套接字的测试需在 Linux 或 macOS 上执行。

```sh
flutter pub get --offline
python -B tool/test_macos_runner.py
dart format --output=none --set-exit-if-changed lib test
flutter analyze --no-pub
flutter test --no-pub -r compact
```

构建任一 Unix 桌面端后，在同一目录运行 daemon 测试。测试会用临时主目录启动 `../../target/release/flint-daemon desktop-serve`，核对子进程 PID 和会话列表，请求正常退出并检查套接字已移除。

```sh
flutter test --no-pub --dart-define=FLINT_TEST_DAEMON=true test/unix_ipc_test.dart
```

手动验证时，先取消工作区选择，再打开选择器并选取本地目录。尝试将窗口缩至 960 × 640。任务运行中或等待审批时关闭窗口，macOS 还需测试 ⌘Q。再次关闭窗口时，退出确认提示应继续显示。先取消退出，确认任务仍在，再确认退出。如果检查后台任务时服务响应超时，窗口会在中断子进程前请求确认。关闭仅查看历史记录的窗口时，后台服务应继续运行。

托盘设置仅在 Windows 上显示。在 macOS 输入框中用 ⌘V 分别粘贴截图、在访达中复制的五张以上图片和纯文本。Runner 接受单帧 PNG 和 TIFF 图片数据，PNG 上限为 10 MiB，访达粘贴最多返回四个本地图片路径。Linux 暂不支持粘贴剪贴板图片。

## 桌面包检查

构建后回到仓库根目录。使用 Python 3.10 或更高版本，将 `0.1.0` 换成构建版本。[发版流程](RELEASING.md#核对发布文件)单独发布 Unix CLI 压缩包。

在 x64 Linux 上，脚本默认读取 Flutter 发布目录。检查其他目录时传入 `--binary-dir`。

```bash
bash packaging/linux/build-appdir.sh --version 0.1.0 --dry-run
bash packaging/linux/build-deb.sh --version 0.1.0 --dry-run
```

去掉 `--dry-run` 前请准备干净的输出目录。两种打包方式都会将应用程序、后台服务、库与资源一起保留。Debian 构建需要 `dpkg-deb`。AppDir 构建会生成包含启动器、桌面入口和图标的 `dist/Flint.AppDir`，使用 AppImage 工具前可运行 `dist/Flint.AppDir/AppRun` 检查。只提供 CLI 与后台服务的布局预检无法验证 Flutter 资源。

目录、启动器和可执行文件使用 `0755` 权限，库、资源、桌面入口和 Debian 元数据使用 `0644`。Debian 构建会同时生成对应的 `.sha256` 文件。将 AppDir 打包后，单独生成并核验压缩包的校验和。

```bash
bash packaging/linux/build-deb.sh --version 0.1.0
python packaging/release-checksums.py --version 0.1.0 --desktop deb --verify
bash packaging/linux/build-appdir.sh --version 0.1.0
tar -czf dist/Flint.AppDir.tar.gz -C dist Flint.AppDir
python packaging/release-checksums.py --version 0.1.0 --desktop appdir
python packaging/release-checksums.py --version 0.1.0 --desktop appdir --verify
```

在 macOS 上，创建磁盘映像前检查已构建的 `flint.app`。

```bash
bash packaging/macos/build-dmg.sh --version 0.1.0 --dry-run
bash packaging/macos/build-dmg.sh --version 0.1.0
bash packaging/macos/verify-dmg.sh --version 0.1.0
```

版本检查失败时，核对发布版本的数字部分与 `CFBundleShortVersionString`，用匹配的 Flutter 构建版本名重新构建。检查 `Contents/MacOS` 中的 `flint` 与 `flint-daemon` 是否都可执行。实际创建映像时还会检查两个程序是否都支持 arm64。

未设置 `FLINT_MACOS_SIGN_IDENTITY` 时，社区构建会跳过签名。需要签名时，先用 Xcode 签署应用，再把该变量设为本机钥匙串中的签名身份。脚本会核验应用签名，离线签署映像并验证映像签名。签名失败会终止构建。离线签名不带安全时间戳，分发所需的时间戳和公证需另行处理。

脚本会核对最终的 `.sha256` 文件并运行 `hdiutil verify`，通过后才保存 `dist/flint-0.1.0-macos-arm64.dmg` 和校验文件。未设置签名身份时，可给校验脚本传入 `--require-signature` 来核验已签名映像。在任意系统上只检查校验和时，运行 `python packaging/release-checksums.py --version 0.1.0 --desktop dmg --verify`。桌面包校验文件独立于 `SHA256SUMS.txt`。

## 本地 IPC

桌面端和 CLI 共用 `~/.flint/history.sock`。完整路径编码后必须少于 100 个 UTF-8 字节。daemon 管理私有目录（`0700`）与套接字（`0600`）。遇到访问错误时，请核对所有者和权限后重试。仅当初次读取会话时端点缺失或拒绝连接，桌面端才会启动同目录的 daemon。遗留套接字由 daemon 自行检查和回收。

每帧以 4 字节大端载荷长度开头。历史请求上限为 1 KiB，桌面命令上限为 400 KiB。响应上限为 16 MiB，包含首字节状态码（0 表示成功，1 表示后端错误）及随后的 UTF-8 JSON。
