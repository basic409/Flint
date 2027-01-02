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


DART = "\n".join(read(DESKTOP / "lib" / name)
                 for name in ("main.dart", "ui/shell.dart"))
GTK = read(LINUX / "runner/my_application.cc")


class RunnerContract(unittest.TestCase):
    def test_window_channel(self):
        channels = re.findall(r"_windowChannel\s*=\s*MethodChannel\('([^']+)'\)", DART)
        self.assertEqual(channels, ["flint/window", "flint/window"])
        self.assertRegex(GTK, r'fl_method_channel_new\([^;]*"flint/window"')
        self.assertRegex(GTK, r'fl_method_channel_set_method_call_handler\('
                              r'self->channel,\s*window_call,')
        calls = re.findall(
            r"_windowChannel\s*\.invoke(List)?Method<([^>]+)>\(\s*'(\w+)'", DART)
        results = {(name, f"List<{kind}>" if many else kind)
                   for many, kind, name in calls}
        self.assertEqual(results, {
            ("confirmQuit", "void"), ("restoreWindow", "void"),
            ("startDaemon", "void"), ("setTheme", "void"),
            ("setHideToTray", "void"), ("pickWorkspace", "String"),
            ("pickImages", "List<String>"), ("readClipboardImage", "Object?"),
        })
        handlers = set(re.findall(r'g_str_equal\(method,\s*"(\w+)"\)', GTK))
        self.assertEqual(handlers, {name for name, _ in results})
        self.assertEqual(set(re.findall(r"call\.method [!=]= '(\w+)'", DART)),
                         {"requestQuit"})
        self.assertRegex(GTK, r'fl_method_channel_invoke_method\([^;]*"requestQuit",\s*nullptr,')
        self.assertIn("fl_method_call_respond_not_implemented(call, nullptr)", GTK)

    def test_window_arguments(self):
        no_args = re.findall(r"_windowChannel\s*\.invoke(?:List)?Method<[^>]+>"
                             r"\(\s*'(\w+)'\s*,?\s*\)", DART)
        self.assertEqual(set(no_args), {
            "pickWorkspace", "pickImages", "readClipboardImage",
            "startDaemon", "restoreWindow",
        })
        maps = re.findall(r"invokeMethod<void>\(\s*'(confirmQuit|setTheme)',\s*"
                          r"(?:<String, Object>)?\{([^}]*)\}", DART)
        self.assertEqual({name for name, _ in maps}, {"confirmQuit", "setTheme"})
        colors = {"captionColor", "textColor", "borderColor"}
        for name, body in maps:
            keys = set(re.findall(r"'(\w+)'\s*:", body))
            self.assertEqual(keys, {"stopDaemon"} if name == "confirmQuit"
                             else colors | {"dark"})
        for key, variable in (("stopDaemon", "stop"), ("dark", "dark")):
            self.assertIn(f'fl_value_lookup_string(args, "{key}")', GTK)
            self.assertIn(f"fl_value_get_type({variable}) != FL_VALUE_TYPE_BOOL", GTK)
        self.assertEqual(set(re.findall(r'theme_rgb\(args, "(\w+)"', GTK)), colors)
        self.assertIn("fl_value_get_type(value) != FL_VALUE_TYPE_INT", GTK)
        self.assertTrue(re.search(r"invokeMethod<void>\('setHideToTray',\s*value\)", DART))
        self.assertRegex(GTK, r'"setHideToTray"\)\)\s*\{[^}]*'
                              r'fl_value_get_type\(args\) != FL_VALUE_TYPE_BOOL')
        self.assertNotIn("gtk_widget_hide(", GTK)

    def test_local_picker_results_and_cleanup(self):
        self.assertIn('pick_files(window, call, g_str_equal(method, "pickImages"))', GTK)
        self.assertIn("gtk_file_chooser_set_local_only(chooser, TRUE)", GTK)
        self.assertIn("gtk_file_chooser_set_create_folders(chooser, FALSE)", GTK)
        self.assertIn("images ? fl_value_new_list() : nullptr", GTK)
        self.assertIn("fl_value_append_take(result, fl_value_new_string(path))", GTK)
        self.assertIn("result = fl_value_new_string(path)", GTK)
        self.assertIn("g_slist_free_full(files, g_free)", GTK)
        self.assertIn("g_autoptr(GtkFileChooserNative)", GTK)
        self.assertIn("gtk_native_dialog_destroy(", GTK)
        self.assertIn("gtk_widget_destroy(dialog)", GTK)

    def test_clipboard_result_and_lifetime(self):
        self.assertTrue(re.search(r"result\['bytes'\]\s+case\s+final Uint8List", DART))
        self.assertRegex(GTK, r'"bytes",\s*fl_value_new_uint8_list\(')
        self.assertIn('gdk_atom_intern_static_string("image/png")', GTK)
        before_request, _, request = GTK.partition("gtk_clipboard_request_contents(")
        self.assertRegex(before_request, r'if \(!clipboard\)\s*\{\s*'
                         r'fl_method_call_respond_success\(call, nullptr, nullptr\);'
                         r'\s*return;\s*\}')
        self.assertRegex(request, r'^clipboard,\s*png,\s*clipboard_received,\s*'
                                  r'g_object_ref\(call\)\)')
        self.assertIn("g_autoptr(FlMethodCall) call", GTK)
        self.assertNotIn("g_object_unref(clipboard)", GTK)
        self.assertNotIn("gtk_clipboard_wait_for_", GTK)
        png = read(LINUX / "runner/clipboard_png.cc")
        errors = set(re.findall(r'"(clipboard_\w+)"', png))
        self.assertEqual(errors, {"clipboard_size", "clipboard_pixels", "clipboard_invalid"})
        self.assertLessEqual(errors, set(re.findall(r"'(clipboard_\w+)'\s*=>", DART)))

    def test_desktop_entry(self):
        config = configparser.ConfigParser(interpolation=None)
        config.read_string(read(PACKAGING / "flint.desktop"))
        entry = config["Desktop Entry"]
        self.assertEqual(entry["Type"], "Application")
        self.assertEqual(entry["Name"], "Flint")
        self.assertEqual(entry["Exec"], "flint")
        self.assertEqual(entry["Icon"], "flint")
        self.assertTrue((PACKAGING / "flint.svg").is_file())
        self.assertIn('gtk_window_set_title(window, "Flint")', GTK)
        self.assertIn('gtk_window_set_icon_name(window, "flint")', GTK)
        cmake = read(LINUX / "CMakeLists.txt")
        self.assertIn('set(BINARY_NAME "flint")', cmake)
        for name in ("flint.desktop", "flint.svg"):
            self.assertIn(f'/{name}"', cmake)

    def test_runner_build_inputs(self):
        cmake = read(LINUX / "runner/CMakeLists.txt")
        executable = re.search(r"add_executable\(\$\{BINARY_NAME\}([^)]*)\)", cmake)
        self.assertIsNotNone(executable)
        sources = set(re.findall(r'"([^"]+\.cc)"', executable.group(1)))
        expected = {p.name for p in (LINUX / "runner").glob("*.cc")}
        expected.add("${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc")
        self.assertEqual(sources, expected)
        self.assertIn('APPLICATION_ID="${APPLICATION_ID}"', cmake)
        root = read(LINUX / "CMakeLists.txt")
        self.assertIn('add_dependencies(${BINARY_NAME} flint_daemon)', root)
        self.assertIn('include(flutter/generated_plugins.cmake)', root)
        self.assertIn('fl_register_plugins(FL_PLUGIN_REGISTRY(view))', GTK)

    def test_no_native_plugins(self):
        # The locked Flutter UI packages have no Linux or FFI registrants.
        cmake = read(LINUX / "flutter/generated_plugins.cmake")
        for name in ("FLUTTER_PLUGIN_LIST", "FLUTTER_FFI_PLUGIN_LIST"):
            entries = re.findall(rf"list\(APPEND\s+{name}\b([^)]*)\)", cmake)
            self.assertEqual([entry.strip() for entry in entries], [""])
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
        self.assertIn("g_file_test(daemon, G_FILE_TEST_IS_SYMLINK)", GTK)
        self.assertIn("g_file_test(daemon, G_FILE_TEST_IS_EXECUTABLE)", GTK)
        self.assertRegex(GTK, r'g_subprocess_new\([^;]*daemon,\s*"desktop-serve",\s*nullptr\)')


if __name__ == "__main__":
    unittest.main()
