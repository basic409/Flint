"""Offline macOS Runner checks. Run with python apps/desktop/tool/test_macos_runner.py."""

import json
from pathlib import Path
import plistlib
import posixpath
import re
import struct
import unittest
import xml.etree.ElementTree as ET


DESKTOP = Path(__file__).resolve().parents[1]
MAC = DESKTOP / "macos"
RUNNER = MAC / "Runner"
PROJECT = MAC / "Runner.xcodeproj"
GENERATED_CONFIG = "Flutter/ephemeral/Flutter-Generated.xcconfig"
GENERATED_PACKAGE = "Flutter/ephemeral/Packages/FlutterGeneratedPluginSwiftPackage"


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
            self.assertEqual(ET.fromstring(data).tag, "plist")
            return plistlib.loads(data, fmt=plistlib.FMT_XML)

        info = plist("Info.plist")
        self.assertEqual(info["NSMainNibFile"], "MainMenu")
        self.assertEqual(info["NSPrincipalClass"], "NSApplication")
        self.assertEqual(info["CFBundlePackageType"], "APPL")
        self.assertEqual(info["CFBundleExecutable"], "$(EXECUTABLE_NAME)")
        self.assertEqual(info["CFBundleIdentifier"], "$(PRODUCT_BUNDLE_IDENTIFIER)")
        self.assertEqual(info["LSMinimumSystemVersion"], "$(MACOSX_DEPLOYMENT_TARGET)")
        self.assertEqual(plist("DebugProfile.entitlements"), {"com.apple.security.cs.allow-jit": True})
        self.assertEqual(plist("Release.entitlements"), {})

    def test_nib_and_icons(self):
        nib = ET.parse(RUNNER / "Base.lproj/MainMenu.xib")
        window = nib.find(".//window[@customClass='MainFlutterWindow']")
        outlet = nib.find(".//customObject[@customClass='AppDelegate']//outlet[@property='mainFlutterWindow']")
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
        scheme = ET.parse(PROJECT / "xcshareddata/xcschemes/Runner.xcscheme")
        for ref in scheme.iter("BuildableReference"):
            target = objects[ref.get("BlueprintIdentifier")]
            self.assertEqual(target["name"], ref.get("BlueprintName"))
            self.assertEqual(paths[target["productReference"]], ref.get("BuildableName"))
        targets = {objects[k]["name"]: objects[k] for k in root["targets"]}
        runner = targets["Runner"]
        phases = {objects[k]["isa"]: objects[k] for k in runner["buildPhases"]}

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
                self.assertTrue("arm64" in archs or "$(ARCHS_STANDARD)" in archs)
                for key, value in settings.items():
                    if key.startswith("EXCLUDED_ARCHS"):
                        self.assertNotIn("arm64", value)
                if owner is runner:
                    self.assertEqual(base, "Runner/Configs/AppInfo.xcconfig")
                    self.assertEqual(settings["INFOPLIST_FILE"], "Runner/Info.plist")
                    entitlement = "Release" if cfg["name"] == "Release" else "DebugProfile"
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

    def test_plugin_registrant(self):
        # Flutter and material_ui currently need no native macOS plugins.
        registrant = read(MAC / "Flutter/GeneratedPluginRegistrant.swift")
        self.assertEqual(set(re.findall(r"(?m)^import (\w+)", registrant)), {"FlutterMacOS", "Foundation"})
        self.assertRegex(registrant, r"func RegisterGeneratedPlugins\([^)]*\)\s*\{\s*\}")
        self.assertIn("RegisterGeneratedPlugins(registry: controller)", read(RUNNER / "MainFlutterWindow.swift"))

    def check_channels(self, dart, swift):
        dart_names = re.findall(r"""\bMethodChannel\s*\(\s*['"]([^'"]+)['"]""", dart)
        swift_names = re.findall(r'\bFlutterMethodChannel\s*\(\s*name:\s*"([^"]+)"', swift)
        self.assertEqual(set(dart_names), {"flint/window"})
        self.assertCountEqual(swift_names, set(dart_names))
        channels = set(re.findall(r"\b(\w+)\s*=\s*(?:const\s+)?MethodChannel\s*\(", dart))
        calls = {
            name: (kind, result)
            for var, kind, result, name in re.findall(
                r"""(\w+)\s*\.invoke(List|Map)?Method(?:<([^>]+)>)?\s*\(\s*['"](\w+)['"]""", dart)
            if var in channels
        }
        switch = re.search(r"switch\s+call\.method\s*\{(.*?)default\s*:", swift, re.S)
        branches = re.findall(r'case\s+("[^:\n]+")\s*:', switch[1])
        methods = re.findall(r'"(\w+)"', "\n".join(branches))
        self.assertCountEqual(methods, calls.keys())
        self.assertEqual(calls["pickImages"], ("List", "String"))
        self.assertEqual(calls["pickWorkspace"], ("", "String"))
        self.assertEqual(calls["readClipboardImage"], ("", "Object?"))
        callbacks = re.findall(r"""\bcall\.method\s*[!=]=\s*['"](\w+)['"]""", dart)
        self.assertEqual(set(callbacks), {"requestQuit"})
        self.assertEqual(set(re.findall(r'\.invokeMethod\(\s*"(\w+)"', swift)), set(callbacks))

    def test_window_channel(self):
        # Include main.dart, ui/shell.dart and any future lib/platform/ files.
        dart = source_tree(DESKTOP / "lib", ".dart")
        swift = source_tree(RUNNER, ".swift")
        self.check_channels(dart, swift)
        with self.assertRaises(AssertionError):
            self.check_channels(dart, swift.replace('"pickImages"', '"pickImage"'))
        with self.assertRaises(AssertionError):
            self.check_channels(dart, swift.replace('"flint/window"', '"flint/windows"'))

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
