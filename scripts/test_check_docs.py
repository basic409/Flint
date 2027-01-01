"""Offline regression tests for the documentation checker, using in-memory pages."""

from pathlib import Path
import runpy
import unittest


validate = runpy.run_path(str(Path(__file__).with_name("check-docs.py")))["validate"]


class DocumentationTests(unittest.TestCase):
    def setUp(self):
        self.pages = {
            "docs/Guide.md": "# Guide\n\n## First step\n\n## First step",
            "docs/zh-CN/Guide.md": "# 使用指南\n\n开始\n----\n",
        }

    def inspect(self, text):
        self.pages["README.md"] = text
        return validate(set(self.pages) | {"docs", "photo (1).png"}, self.pages)

    def test_local_targets(self):
        self.pages["docs/zh-CN/Guide.md"] += "[English](../Guide.md#first-step)\n"
        errors, pairs, count = self.inspect(
            '# Index\n[local](#index) [repeat](docs/Guide.md#first-step-1 "repeat")\n'
            '[中文](docs/zh-CN/Guide.md#%E5%BC%80%E5%A7%8B) ![one](photo%20(1).png)\n'
            '<a id="top"></a> [explicit](#top)\n[guide]: docs/Guide.md\n'
            '[![two](<photo (1).png>)](docs/Guide.md#guide)'
        )
        self.assertEqual((errors, pairs, count), ([], 1, 9))

    def test_missing_translations_in_both_directions(self):
        self.pages["docs/extra/More.md"] = "# More"
        self.pages["docs/zh-CN/Other.md"] = "# Other"
        errors, pairs, _ = self.inspect("")
        self.assertEqual(pairs, 1)
        self.assertEqual(len(errors), 2)
        self.assertIn("docs/zh-CN/extra/More.md: missing translation", errors)
        self.assertIn("docs/Other.md: missing translation", errors)

    def test_navigation_parity(self):
        self.pages["README.zh-CN.md"] = "[中文](docs/zh-CN/Guide.md)"
        errors, _, _ = self.inspect("[English](docs/Guide.md)")
        self.assertEqual(len(errors), 1)
        self.assertIn("different documentation indexes", errors[0])

    def test_bad_targets(self):
        for target in (
            "docs/guide.md", "missing", "docs/Guide.md#typo",
            "#not-here", "../outside.md", "%2e%2e/outside.md",
        ):
            with self.subTest(target=target):
                errors, _, count = self.inspect(f"\n[check]({target})")
                self.assertEqual(count, 1)
                self.assertEqual(len(errors), 1)
                self.assertTrue(errors[0].startswith("README.md:2:"))

    def test_examples_do_not_create_links_or_anchors(self):
        errors, _, count = self.inspect(
            "~~~md\n# Example\n[bad](missing.md)\n~~~\n"
            "`[ignore](missing)` <!-- [also](missing) -->\n"
            "[external](https://example.invalid) [check](#example)"
        )
        self.assertEqual(count, 1)
        self.assertEqual(errors, ["README.md:6: missing anchor"])

    def test_content_checks_cover_code_without_echoing_it(self):
        cases = [
            ("L" + str(2), "internal terminology"),
            ("4" + " KiB", "internal terminology"),
            ("三级" + "权限", "internal terminology"),
            ("INTERNAL" + ".md", "private document name"),
            ("Z" + ":" + chr(92) + "example", "local absolute path"),
            ("/" + "home" + "/example", "local absolute path"),
            ("Bearer " + "x" * 12, "possible credential"),
        ]
        for sample, category in cases:
            errors, _, _ = self.inspect(f"```\n{sample}\n```")
            self.assertEqual(errors, [f"README.md:2: {category}"])

    def test_ordinary_prose_and_api_paths(self):
        errors, _, _ = self.inspect("A basic calculation. `64 KiB` `/v1/models`")
        self.assertEqual(errors, [])


if __name__ == "__main__":
    unittest.main()
