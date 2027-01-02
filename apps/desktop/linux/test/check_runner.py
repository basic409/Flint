"""Check the Linux runner against the checkout without loading GTK or Flutter."""

import configparser
from pathlib import Path
import re
import unittest


LINUX = Path(__file__).resolve().parents[1]
DESKTOP = LINUX.parent
PACKAGING = DESKTOP.parents[1] / "packaging" / "linux"


def read(path):
    return path.read_text(encoding="utf-8")


class RunnerContract(unittest.TestCase):
    def test_window_channel(self):
        dart = "\n".join(read(DESKTOP / "lib" / name)
                         for name in ("main.dart", "ui/shell.dart"))
        gtk = read(LINUX / "runner/my_application.cc")
        channels = re.findall(r"_windowChannel\s*=\s*MethodChannel\('([^']+)'\)", dart)
        self.assertEqual(channels, ["flint/window", "flint/window"])
        self.assertRegex(gtk, r'fl_method_channel_new\([^;]*"flint/window"')
        methods = set(re.findall(
            r"_windowChannel\s*\.invokeMethod<[^>]+>\(\s*'(\w+)'", dart))
        handlers = set(re.findall(r'g_str_equal\(method,\s*"(\w+)"\)', gtk))
        self.assertEqual(handlers, methods | {"pickImages"})
        self.assertEqual(set(re.findall(r"call\.method [!=]= '(\w+)'", dart)),
                         {"requestQuit"})
        self.assertRegex(gtk, r'fl_method_channel_invoke_method\([^;]*"requestQuit"')
        for key in ("stopDaemon", "dark", "captionColor", "textColor", "borderColor"):
            self.assertIn(f"'{key}'", dart)
            self.assertIn(f'"{key}"', gtk)
        self.assertTrue(re.search(r"result\['bytes'\]\s+case\s+final Uint8List", dart),
                        "Expected a typed PNG byte array in the Dart paste handler")
        self.assertRegex(gtk, r'"bytes",\s*fl_value_new_uint8_list\(')
        self.assertIn('gdk_atom_intern_static_string("image/png")', gtk)
        self.assertIn("gtk_clipboard_request_contents(", gtk)
        self.assertNotIn("gtk_clipboard_wait_for_", gtk)

    def test_desktop_entry(self):
        config = configparser.ConfigParser(interpolation=None)
        config.read_string(read(PACKAGING / "flint.desktop"))
        entry = config["Desktop Entry"]
        self.assertEqual(entry["Type"], "Application")
        self.assertEqual(entry["Name"], "Flint")
        self.assertEqual(entry["Exec"], "flint")
        self.assertEqual(entry["Icon"], "flint")
        self.assertTrue((PACKAGING / "flint.svg").is_file())
        gtk = read(LINUX / "runner/my_application.cc")
        self.assertIn('gtk_window_set_title(window, "Flint")', gtk)
        self.assertIn('gtk_window_set_icon_name(window, "flint")', gtk)
        cmake = read(LINUX / "CMakeLists.txt")
        self.assertIn('set(BINARY_NAME "flint")', cmake)
        for name in ("flint.desktop", "flint.svg"):
            self.assertIn(f'/{name}"', cmake)

    def test_no_native_plugins(self):
        # The locked Flutter UI packages have no Linux or FFI registrants.
        cmake = read(LINUX / "flutter/generated_plugins.cmake")
        for name in ("FLUTTER_PLUGIN_LIST", "FLUTTER_FFI_PLUGIN_LIST"):
            self.assertRegex(cmake, rf"list\(APPEND\s+{name}\s*\)")
        registrant = read(LINUX / "flutter/generated_plugin_registrant.cc")
        self.assertRegex(registrant, r"void fl_register_plugins\([^)]*\)\s*\{\s*\}")

    def test_relocatable_runner_without_shell(self):
        sources = [LINUX / "CMakeLists.txt"]
        for folder in ("runner", "flutter"):
            sources.extend(p for p in (LINUX / folder).iterdir()
                           if p.suffix in (".cc", ".h", ".cmake", ".txt"))
        for path in sources:
            with self.subTest(path=path.name):
                source = read(path)
                self.assertNotRegex(source, r"(?i)\b[a-z]:[\\/]|/(home|Users|root|tmp|mnt)/")
                self.assertNotRegex(source, r"\b(system|popen|g_spawn_command_line_\w+)\s*\(")
                self.assertNotRegex(source, r"\b(?:ba)?sh\s+-c\b")
        self.assertIn("cargo build --offline --locked", read(LINUX / "CMakeLists.txt"))
        self.assertRegex(read(LINUX / "runner/my_application.cc"),
                         r'g_subprocess_new\([^;]*daemon,\s*"desktop-serve",\s*nullptr\)')


if __name__ == "__main__":
    unittest.main()
