"""Offline macOS Runner checks. Run with python apps/desktop/tool/test_macos_runner.py."""

import json
from pathlib import Path
import plistlib
import posixpath
import re
import runpy
import struct
import subprocess
import unittest
import xml.etree.ElementTree as ET


DESKTOP = Path(__file__).resolve().parents[1]
MAC = DESKTOP / "macos"
RUNNER = MAC / "Runner"
PROJECT = MAC / "Runner.xcodeproj"
GENERATED_CONFIG = "Flutter/ephemeral/Flutter-Generated.xcconfig"
GENERATED_PACKAGE = "Flutter/ephemeral/Packages/FlutterGeneratedPluginSwiftPackage"
BASH = runpy.run_path(str(DESKTOP.parents[1] / "packaging/test_packaging.py"))["BASH"]


def read(path):
    return path.read_text(encoding="utf-8")


def source_tree(directory, suffix):
    # Keep quoted literals, including URLs, but ignore commented-out handlers.
    pattern = r"""("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|//[^\n]*|/\*.*?\*/"""
    return "\n".join(re.sub(pattern, r"\1", read(p), flags=re.S)
                     for p in sorted(directory.rglob("*" + suffix)))


def parse_project(text):
    """Read Xcode's OpenStep dictionaries and arrays without plutil or CocoaPods."""
    pattern = r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|[{}()=;,]|[^\s{}()=;,"]+'
    tokens = [token for token in re.findall(pattern, text, re.S)
              if not token.startswith(("//", "/*"))]
    tokens.reverse()

    def expect(token):
        if tokens.pop() != token:
            raise ValueError(f"Expected {token!r} in project.pbxproj")

    def value():
        token = tokens.pop()
        if token == "{":
            fields = {}
            while tokens[-1] != "}":
                key = value()
                expect("=")
                if key in fields:
                    raise ValueError(f"Duplicate key {key}")
                fields[key] = value()
                expect(";")
            tokens.pop()
            return fields
        if token == "(":
            items = []
            while tokens[-1] != ")":
                items.append(value())
                if tokens[-1] != ")":
                    expect(",")
            tokens.pop()
            return items
        return json.loads(token) if token.startswith('"') else token

    project = value()
    if tokens:
        raise ValueError("Trailing project data")
    return project


def references(value):
    if isinstance(value, dict):
        yield from references(list(value.keys()))
        yield from references(list(value.values()))
    elif isinstance(value, list):
        for item in value:
            yield from references(item)
    elif re.fullmatch(r"[0-9A-Fa-f]{24}", value):
        yield value


class MacRunnerTests(unittest.TestCase):
    def test_plists(self):
        def plist(name):
            data = (RUNNER / name).read_bytes()
            root = ET.fromstring(data)
            self.assertEqual(root.tag, "plist")
            values = plistlib.loads(data, fmt=plistlib.FMT_XML)
            self.assertEqual(len(root.findall("dict/key")), len(values), f"Duplicate key in {name}")
            return values

        info = plist("Info.plist")
        self.assertEqual(info["NSMainNibFile"], "MainMenu")
        self.assertEqual(info["NSPrincipalClass"], "NSApplication")
        self.assertEqual(info["CFBundlePackageType"], "APPL")
        self.assertEqual(info["CFBundleExecutable"], "$(EXECUTABLE_NAME)")
        self.assertEqual(info["CFBundleIdentifier"], "$(PRODUCT_BUNDLE_IDENTIFIER)")
        self.assertEqual(info["LSMinimumSystemVersion"], "$(MACOSX_DEPLOYMENT_TARGET)")
        debug = plist("DebugProfile.entitlements")
        self.assertEqual(set(debug), {"com.apple.security.cs.allow-jit"})
        self.assertIs(debug["com.apple.security.cs.allow-jit"], True)
        self.assertEqual(plist("Release.entitlements"), {})

    def test_nib_and_icons(self):
        nib = ET.parse(RUNNER / "Base.lproj/MainMenu.xib")
        ids = [element.get("id") for element in nib.iter() if "id" in element.attrib]
        self.assertEqual(len(ids), len(set(ids)))
        for element in nib.iter():
            for key in ("target", "destination"):
                if key in element.attrib:
                    self.assertIn(element.get(key), ids)
        self.assertRegex(read(RUNNER / "Configs/AppInfo.xcconfig"), r"(?m)^PRODUCT_MODULE_NAME = Runner$")
        delegate = nib.find(".//customObject[@customClass='AppDelegate']")
        self.assertEqual(nib.find(".//outlet[@property='delegate']").get("destination"), delegate.get("id"))
        window = nib.find(".//window[@customClass='MainFlutterWindow']")
        for element in (delegate, window):
            self.assertEqual(element.get("customModule"), "Runner")
        outlet = delegate.find(".//outlet[@property='mainFlutterWindow']")
        self.assertEqual(outlet.get("destination"), window.get("id"))
        for action in ("performClose:", "terminate:"):
            self.assertIsNotNone(nib.find(f".//action[@selector='{action}']"))
        icons = RUNNER / "Assets.xcassets/AppIcon.appiconset"
        slots = set()
        for image in json.loads(read(icons / "Contents.json"))["images"]:
            size = int(image["size"].split("x")[0])
            scale = int(image["scale"].removesuffix("x"))
            slots.add((size, scale))
            self.assertEqual(image["idiom"], "mac")
            png = (icons / image["filename"]).read_bytes()
            self.assertEqual(png[:8], b"\x89PNG\r\n\x1a\n")
            self.assertEqual(struct.unpack(">II", png[16:24]), (size * scale,) * 2)
        self.assertEqual(slots, {(n, k) for n in (16, 32, 128, 256, 512) for k in (1, 2)})

    def check_references(self, project):
        objects = project["objects"]
        seen = set()
        remaining = [project["rootObject"]]
        while remaining:
            key = remaining.pop()
            if key in seen:
                continue
            if key not in objects:
                self.fail(f"Dangling Xcode reference {key}")
            seen.add(key)
            remaining.extend(references(objects[key]))
        self.assertEqual(seen, set(objects), "Unreachable Xcode objects")

        paths = {}

        def visit(key, parent):
            obj = objects[key]
            self.assertNotIn(key, paths, "Repeated group member")
            if obj["sourceTree"] == "BUILT_PRODUCTS_DIR":
                self.assertIn(obj["path"], {"flint.app", "RunnerTests.xctest"})
                paths[key] = obj["path"]
                return
            self.assertEqual(obj["sourceTree"], "<group>")
            path = posixpath.normpath(posixpath.join(parent, obj.get("path", "")))
            paths[key] = path
            if obj["isa"] in ("PBXGroup", "PBXVariantGroup"):
                for child in obj["children"]:
                    visit(child, path)
            else:
                self.assertEqual(obj["isa"], "PBXFileReference")
                # Only Flutter's two generated inputs may be absent on a clean checkout.
                if path not in (GENERATED_CONFIG, GENERATED_PACKAGE):
                    file = MAC / path
                    self.assertIn(MAC, file.resolve().parents)
                    self.assertTrue(file.exists(), f"Missing Xcode input {path}")
                    self.assertEqual(file.resolve().relative_to(MAC).as_posix(), path)

        root = objects[project["rootObject"]]
        visit(root["mainGroup"], ".")
        for key, obj in objects.items():
            self.assertNotEqual(obj["isa"], "XCRemoteSwiftPackageReference")
            if obj["isa"] == "PBXFileReference":
                self.assertIn(key, paths)
            if obj["isa"] == "XCLocalSwiftPackageReference":
                self.assertEqual(obj["relativePath"], GENERATED_PACKAGE)
            if obj["isa"] == "PBXBuildFile" and "fileRef" in obj:
                self.assertIn(objects[obj["fileRef"]]["isa"], ("PBXFileReference", "PBXVariantGroup"))
        return paths

    def test_project(self):
        workspace = ET.parse(MAC / "Runner.xcworkspace/contents.xcworkspacedata")
        self.assertEqual(workspace.find("FileRef").get("location"), "group:Runner.xcodeproj")
        project = parse_project(read(PROJECT / "project.pbxproj"))
        objects = project["objects"]
        paths = self.check_references(project)
        root = objects[project["rootObject"]]
        package, = root["packageReferences"]
        self.assertEqual(objects[package]["isa"], "XCLocalSwiftPackageReference")
        scheme = ET.parse(PROJECT / "xcshareddata/xcschemes/Runner.xcscheme")
        for ref in scheme.iter("BuildableReference"):
            target = objects[ref.get("BlueprintIdentifier")]
            self.assertEqual(target["name"], ref.get("BlueprintName"))
            self.assertEqual(paths[target["productReference"]], ref.get("BuildableName"))
        targets = {objects[k]["name"]: objects[k] for k in root["targets"]}
        runner = targets["Runner"]
        phases = {objects[k]["isa"]: objects[k] for k in runner["buildPhases"]}
        self.assertEqual(len(phases), len(runner["buildPhases"]))
        product, = runner["packageProductDependencies"]
        self.assertEqual(objects[product]["productName"], "FlutterGeneratedPluginSwiftPackage")
        framework, = phases["PBXFrameworksBuildPhase"]["files"]
        self.assertEqual(objects[framework]["productRef"], product)
        test_ref = scheme.find(".//TestableReference[@skipped='NO']/BuildableReference")
        self.assertEqual(objects[test_ref.get("BlueprintIdentifier")], targets["RunnerTests"])
        test_sources = [objects[k] for k in targets["RunnerTests"]["buildPhases"]
                        if objects[k]["isa"] == "PBXSourcesBuildPhase"]
        self.assertEqual([paths[objects[k]["fileRef"]] for k in test_sources[0]["files"]],
                         ["RunnerTests/RunnerTests.swift"])

        def inputs(phase):
            return {objects[k]["fileRef"] for k in phases[phase]["files"]}

        sources = {paths[k] for k in inputs("PBXSourcesBuildPhase")}
        swift = {file.relative_to(MAC).as_posix() for file in RUNNER.rglob("*.swift")}
        self.assertEqual(sources, swift | {"Flutter/GeneratedPluginRegistrant.swift"})
        resources = inputs("PBXResourcesBuildPhase")
        self.assertIn("Runner/Assets.xcassets", {paths[k] for k in resources})
        self.assertIn("Runner/Base.lproj/MainMenu.xib",
                      {paths[child] for k in resources for child in objects[k].get("children", [])})
        script = phases["PBXShellScriptBuildPhase"]["shellScript"]
        self.assertIn("macos_assemble.sh embed", script)
        self.assertIn("bundle_daemon.sh", script)
        self.assertIn("lipo -verify_arch arm64", read(MAC / "bundle_daemon.sh"))

        for owner in (root, runner):
            config_list = objects[owner["buildConfigurationList"]]
            configs = [objects[k] for k in config_list["buildConfigurations"]]
            self.assertEqual({cfg["name"] for cfg in configs}, {"Debug", "Profile", "Release"})
            for cfg in configs:
                settings = cfg["buildSettings"]
                base = paths[cfg["baseConfigurationReference"]]
                archs = settings.get("ARCHS", "$(ARCHS_STANDARD)")
                tokens = archs.split() if isinstance(archs, str) else archs
                self.assertTrue({"arm64", "$(ARCHS_STANDARD)"}.intersection(tokens))
                for key, value in settings.items():
                    if key.startswith("EXCLUDED_ARCHS"):
                        self.assertNotIn("arm64", value)
                if owner is runner:
                    self.assertEqual(base, "Runner/Configs/AppInfo.xcconfig")
                    self.assertEqual(settings["INFOPLIST_FILE"], "Runner/Info.plist")
                    entitlement = "DebugProfile" if cfg["name"] == "Debug" else "Release"
                    self.assertEqual(settings["CODE_SIGN_ENTITLEMENTS"], f"Runner/{entitlement}.entitlements")
                else:
                    mode = "Debug" if cfg["name"] == "Debug" else "Release"
                    self.assertEqual(base, f"Runner/Configs/{mode}.xcconfig")
                    self.assertIn(f'../../Flutter/Flutter-{mode}.xcconfig', read(MAC / base))
                    self.assertIn('"ephemeral/Flutter-Generated.xcconfig"',
                                  read(MAC / f"Flutter/Flutter-{mode}.xcconfig"))

    def test_broken_references_fail(self):
        source = read(PROJECT / "project.pbxproj")
        project = parse_project(source)
        project["objects"][project["rootObject"]]["mainGroup"] = "F" * 24
        with self.assertRaisesRegex(AssertionError, "Dangling Xcode reference"):
            self.check_references(project)
        renamed = source.replace("path = MainFlutterWindow.swift;", "path = Gone.swift;")
        with self.assertRaisesRegex(AssertionError, "Missing Xcode input Runner/Gone.swift"):
            self.check_references(parse_project(renamed))

    @unittest.skipUnless(BASH, "requires Bash")
    def test_verify_arm64_before_install(self):
        # Stub the build tools so this tests control flow without building a daemon.
        harness = """
            PATH=
            PROJECT_DIR=$PWD
            ARCHS=$1 NATIVE_ARCH_ACTUAL=$2
            TARGET_BUILD_DIR=build EXECUTABLE_FOLDER_PATH=MacOS CODE_SIGNING_ALLOWED=NO
            cargo() { :; }
            xcrun() { echo "$*"; return "$verify"; }
            install() { echo install; }
            verify=$3
            . "$PROJECT_DIR/bundle_daemon.sh"
        """
        for archs, host, status in (("arm64", "x86_64", 0), ("x86_64 arm64", "x86_64", 1),
                                    ("", "arm64", 0), ("x86_64", "x86_64", 0)):
            with self.subTest(archs=archs, host=host):
                run = subprocess.run([BASH, "--noprofile", "--norc", "-c", harness, "test",
                                      archs, host, str(status)], cwd=MAC, capture_output=True, text=True)
                self.assertEqual(run.returncode, status, run.stderr)
                expected = []
                if host == "arm64" or "arm64" in archs.split():
                    expected.append("lipo -verify_arch arm64 target/release/flint-daemon")
                if not status:
                    expected.append("install")
                self.assertEqual(run.stdout.splitlines(), expected)

    def test_daemon_launch(self):
        swift = source_tree(RUNNER, ".swift")
        self.assertNotRegex(swift, r"\b(?:system|popen|launchPath|launchedProcess)\b|/(?:bin|Users|opt|home)/")
        self.assertEqual(swift.count("Process()"), 1)
        self.assertIn("Bundle.main.executableURL", swift)
        self.assertIn('executable.deletingLastPathComponent().appendingPathComponent("flint-daemon")', swift)
        self.assertIn("attributes.isRegularFile == true, attributes.isSymbolicLink == false", swift)
        self.assertEqual(re.findall(r"\.executableURL\s*=\s*(.*)", swift), ["url"])
        self.assertEqual(re.findall(r"\.arguments\s*=\s*(.*)", swift), ['["desktop-serve"]'])

    def test_plugin_registrant(self):
        # Flutter and material_ui currently need no native macOS plugins.
        registrant = read(MAC / "Flutter/GeneratedPluginRegistrant.swift")
        self.assertEqual(set(re.findall(r"(?m)^import (\w+)", registrant)), {"FlutterMacOS", "Foundation"})
        self.assertRegex(registrant, r"func RegisterGeneratedPlugins\([^)]*\)\s*\{\s*\}")
        self.assertIn("RegisterGeneratedPlugins(registry: controller)", read(RUNNER / "MainFlutterWindow.swift"))

    def test_clipboard_contract(self):
        composer = read(DESKTOP / "lib/ui/composer.dart")
        reader = read(RUNNER / "ClipboardImage.swift")
        for dart, swift, limit in (("kMaxVisionImageBytes", "maxBytes", "10 * 1024 * 1024"),
                                   ("kMaxVisionImagesPerTurn", "maxFiles", "4")):
            self.assertIn(f"const int {dart} = {limit};", composer)
            self.assertIn(f"static let {swift} = {limit}\n", reader)
        self.assertIn("ClipboardImageReader.maxFiles", read(RUNNER / "MainFlutterWindow.swift"))
        self.assertIn("width * height <= maxPixels", reader)
        self.assertLess(reader.index("width * height <= maxPixels"), reader.index("CGImageSourceCreateImageAtIndex"))
        self.assertIn("encode(image, limit: maxBytes)", reader)
        self.assertIn("CGImageDestinationCreateWithDataConsumer", reader)

    def check_channels(self, dart, swift):
        dart_names = re.findall(r"""\bMethodChannel\s*\(\s*['"]([^'"]+)['"]""", dart)
        swift_names = re.findall(r'\bFlutterMethodChannel\s*\(\s*name:\s*"([^"]+)"', swift)
        self.assertEqual(dart_names, ["flint/window"] * 2)
        self.assertEqual(swift_names, ["flint/window"])
        handlers = re.findall(r"_windowChannel\.setMethodCallHandler\(\s*\(", dart)
        self.assertEqual(len(handlers), 2)
        self.assertIn("channel.setMethodCallHandler", swift)
        self.assertIn("self.channel = channel", swift)
        channels = set(re.findall(r"\b(\w+)\s*=\s*(?:const\s+)?MethodChannel\s*\(", dart))
        # Keep both confirmQuit call sites. A dict keyed by method can mask drift
        # in the history-only window when the desktop call is still correct.
        calls = [
            (name, kind, result)
            for var, kind, result, name in re.findall(
                r"""(\w+)\s*\.invoke(List|Map)?Method(?:<([^>]+)>)?\s*\(\s*['"]([^'"]+)['"]""", dart)
            if var in channels
        ]
        self.assertCountEqual(calls, [
            ("startDaemon", "", "void"), ("pickImages", "List", "String"),
            ("pickWorkspace", "", "String"), ("restoreWindow", "", "void"),
            ("setHideToTray", "", "void"), ("setTheme", "", "void"),
            ("readClipboardImage", "", "Object?"), ("confirmQuit", "", "void"),
            ("confirmQuit", "", "void"),
        ])
        maps = re.findall(
            r"""invokeMethod<void>\(\s*['"](confirmQuit|setTheme)['"],\s*(?:<[^>]+>)?\{([^{}]*)\}""", dart)
        self.assertCountEqual([name for name, _ in maps], ["confirmQuit", "confirmQuit", "setTheme"])
        for name, body in maps:
            keys = re.findall(r"""['"](\w+)['"]\s*:""", body)
            expected = (["stopDaemon"] if name == "confirmQuit"
                        else ["dark", "captionColor", "textColor", "borderColor"])
            self.assertCountEqual(keys, expected)
            for key in keys:
                self.assertIn(f'["{key}"]', swift)
        switch = re.search(r"switch\s+call\.method\s*\{(.*?)default\s*:", swift, re.S)
        self.assertIsNotNone(switch)
        branches = re.findall(r'case\s+("[^:\n]+")\s*:', switch[1])
        methods = re.findall(r'"([^"]+)"', "\n".join(branches))
        self.assertCountEqual(methods, {name for name, _, _ in calls})
        callbacks = re.findall(r"""\bcall\.method\s*[!=]=\s*['"](\w+)['"]""", dart)
        self.assertEqual(callbacks, ["requestQuit"] * 2)
        self.assertEqual(re.findall(r'\.invokeMethod\(\s*"([^"]+)"', swift), ["requestQuit"])
        self.assertIn('channel?.invokeMethod("requestQuit", arguments: nil)', swift)

    def test_window_channel(self):
        # Include main.dart, ui/shell.dart and any future lib/platform/ files.
        dart = source_tree(DESKTOP / "lib", ".dart")
        swift = source_tree(RUNNER, ".swift") + read(MAC / "Flutter/GeneratedPluginRegistrant.swift")
        self.check_channels(dart, swift)
        for old, new in (('"pickImages"', '"pickImage"'), ('"flint/window"', '"flint/windows"'),
                         ('"requestQuit"', '"quit"'), ('"textColor"', '"foreground"'),
                         ("channel.setMethodCallHandler", "channel.unregistered")):
            with self.subTest(swift=old), self.assertRaises(AssertionError):
                self.check_channels(dart, swift.replace(old, new))
        for old, new in (("invokeMethod<void>('confirmQuit'", "invokeMethod<bool>('confirmQuit'"),
                         ("'stopDaemon'", "'stop'"), ("'requestQuit'", "'quit'"),
                         ("invokeListMethod<String>", "invokeMethod<String>")):
            with self.subTest(dart=old), self.assertRaises(AssertionError):
                self.check_channels(dart.replace(old, new, 1), swift)

    def test_windows_parity(self):
        windows = DESKTOP / "windows/runner"
        win = read(windows / "flutter_window.cpp")
        mac = read(RUNNER / "MainFlutterWindow.swift")
        # Windows starts the helper via its pipe DLL. Unix uses the window channel.
        native = set(re.findall(r'method\s*[!=]=\s*"(\w+)"', win))
        cases = re.findall(r'case\s+("[^:\n]+")\s*:', mac)
        self.assertEqual(set(re.findall(r'"(\w+)"', "\n".join(cases))), native | {"startDaemon"})
        for key in ("flint/window", "dark", "captionColor", "stopDaemon", "requestQuit"):
            for source in (win, mac):
                self.assertIn(f'"{key}"', source)
        windows_clipboard = read(windows / "clipboard_image.cpp")
        clipboard = read(RUNNER / "ClipboardImage.swift")
        fields = r'"(clipboard_\w+|mime|image/png|bytes|paths|truncated)"'
        self.assertEqual(set(re.findall(fields, windows_clipboard)), set(re.findall(fields, clipboard)))
        self.assertIn("FlutterStandardTypedData(bytes:", clipboard)


if __name__ == "__main__":
    unittest.main()
