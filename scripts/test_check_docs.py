"""Offline regression tests for the documentation checker, using in-memory pages."""

from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch


checker = runpy.run_path(str(Path(__file__).with_name("check-docs.py")))
validate = checker["validate"]


class DocumentationTests(unittest.TestCase):
    to_zh = "[中文](zh-CN/Guide.md)\n"
    to_en = "[English](../Guide.md)\n"

    def setUp(self):
        self.pages = {
            "docs/Guide.md": self.to_zh + "# Guide\n\n## First step\n\n## First step",
            "docs/zh-CN/Guide.md": self.to_en + "# 使用指南\n\n开始\n----\n\n## 开始\n",
        }

    def inspect(self, text):
        self.pages["README.md"] = text
        pages = self.pages.copy()
        if "README.zh-CN.md" in pages:
            pages["README.md"] = "[中文](README.zh-CN.md)\n" + text
            pages["README.zh-CN.md"] = "[English](README.md)\n" + pages["README.zh-CN.md"]
        return validate(set(pages) | {"docs", "photo (1).png"}, pages)

    def test_local_targets(self):
        self.pages["docs/Guide.md"] += "\n[中文](zh-CN/Guide.md#开始)\n"
        self.pages["docs/zh-CN/Guide.md"] += "[English](../Guide.md#first-step)\n"
        errors, pairs, count = self.inspect(
            '# Index\n[local](#index) [repeat](docs/Guide.md#first-step-1 "repeat")\n'
            '[中文](docs/zh-CN/Guide.md#%E5%BC%80%E5%A7%8B) ![one](photo%20(1).png)\n'
            '<a id="top"></a> [explicit](#top)\n[guide]: docs/Guide.md\n'
            '[![two](<photo (1).png>)](docs/Guide.md#guide)'
        )
        self.assertEqual((errors, pairs, count), ([], 1, 12))

    def test_missing_translations_in_both_directions(self):
        self.pages["docs/extra/More.md"] = "# More"
        self.pages["docs/zh-CN/Other.md"] = "# Other"
        errors, pairs, _ = self.inspect("")
        self.assertEqual(pairs, 1)
        self.assertEqual(len(errors), 2)
        self.assertIn("docs/zh-CN/extra/More.md: missing translation", errors)
        self.assertIn("docs/Other.md: missing translation", errors)

    def test_suffix_layout_and_ambiguous_translation(self):
        self.pages["docs/More.md"] = "# More\n[中文](More.zh-CN.md#更多)"
        self.pages["docs/More.zh-CN.md"] = "# 更多\n<a href='More.md#more'>English</a>"
        self.assertEqual(self.inspect("")[:2], ([], 2))
        self.pages["docs/zh-CN/More.md"] = "# 更多"
        self.assertIn("docs/More.md: duplicate translations", self.inspect("")[0])
        del self.pages["docs/zh-CN/More.md"], self.pages["docs/More.md"]
        self.assertIn("docs/More.md: missing translation", self.inspect("")[0])

    def test_benchmark_guides_require_the_same_commands(self):
        self.pages["benches/perf-gate.md"] = "[中文](perf-gate.zh-CN.md)\n`--check`"
        self.assertIn("benches/perf-gate.zh-CN.md: missing translation", self.inspect("")[0])
        self.pages["benches/perf-gate.zh-CN.md"] = "[English](perf-gate.md)\n`--check`"
        self.assertEqual(self.inspect("")[:2], ([], 2))
        self.pages["benches/perf-gate.zh-CN.md"] += " `--json`"
        self.assertTrue(any("different inline code" in e for e in self.inspect("")[0]))

    def test_identical_omissions_and_non_clickable_links_do_not_pass(self):
        for pattern in ("", "<!-- [link]({}) -->", "![image]({})", "[unused]: {}", "`[link]({})`"):
            with self.subTest(pattern=pattern):
                pages = {
                    "docs/A.md": "# Guide\n" + pattern.format("A.zh-CN.md"),
                    "docs/A.zh-CN.md": "# 指南\n" + pattern.format("A.md"),
                }
                errors, _, _ = validate(set(pages), pages)
                self.assertEqual(sum("missing translation link" in e for e in errors), 2)

    def test_reference_link_must_be_used_both_ways(self):
        self.pages["docs/Guide.md"] = "# Guide\n[中文][ZH]\n[zh]: zh-CN/Guide.md"
        self.pages["docs/zh-CN/Guide.md"] = "# 指南\n[en]: ../Guide.md"
        self.assertEqual(self.inspect("")[0], [
            "docs/zh-CN/Guide.md: missing translation link to docs/Guide.md",
        ])
        self.pages["docs/zh-CN/Guide.md"] += "\n[en][]"
        self.assertEqual(self.inspect("")[0], [])

    def test_heading_markup_and_slug_collisions(self):
        body = (
            "## **Check** [file](photo%20(1).png) `__flag__` ###\n"
            "## [中文][ref]\n[ref]: docs/Guide.md\n"
            "## A\n## A-1\n## A\n## A\n"
            "[go](#check-file-__flag__) [read](#%E4%B8%AD%E6%96%87) [third](#a-2) [last](#a-3)"
        )
        self.assertEqual(self.inspect(body)[0], [])
        self.assertEqual(self.inspect(body + "\n[bad](#a-4)")[0], ["README.md:9: missing anchor"])

    def test_navigation_parity(self):
        self.pages["README.zh-CN.md"] = "| [中文](docs/zh-CN/Guide.md) |"
        errors, _, _ = self.inspect("| [English](docs/Guide.md) |")
        self.assertEqual(len(errors), 1)
        self.assertIn("different documentation indexes", errors[0])

    def test_translated_prose_links_are_separate_from_the_index(self):
        index = "| [Guide](docs/Guide.md) | [指南](docs/zh-CN/Guide.md) |"
        self.pages["README.zh-CN.md"] = "[请参阅](docs/zh-CN/Guide.md)\n" + index
        errors, _, _ = self.inspect("[See also](docs/Guide.md)\n" + index)
        self.assertEqual(errors, [])

    def test_both_indexes_omit_the_same_guide(self):
        self.pages["README.zh-CN.md"] = ""
        errors, _, _ = self.inspect("")
        self.assertEqual(errors, ["README indexes must cover all bilingual guides"])

    def test_both_indexes_swap_the_same_two_translations(self):
        self.pages["docs/More.md"] = "# More\n[中文](zh-CN/More.md)"
        self.pages["docs/zh-CN/More.md"] = "# 更多\n[English](../More.md)"
        index = (
            "| [Guide](docs/Guide.md) | [更多](docs/zh-CN/More.md) |\n"
            "| [More](docs/More.md) | [指南](docs/zh-CN/Guide.md) |"
        )
        self.pages["README.zh-CN.md"] = index
        errors, _, _ = self.inspect(index)
        self.assertEqual(len(errors), 1)
        self.assertIn("pair each English guide", errors[0])

    def test_required_pages_cannot_disappear_together(self):
        check = checker["check"]
        stderr = StringIO()
        with patch.dict(check.__globals__, inventory=lambda root: (set(self.pages), self.pages)):
            with redirect_stderr(stderr):
                self.assertEqual(check(Path(".")), 1)
        for name in ("README.md", "README.zh-CN.md", "docs/FAQ.md", "docs/HOOKS.md"):
            self.assertIn(f"{name}: required documentation missing", stderr.getvalue())

    def test_different_heading_levels_or_counts(self):
        for suffix in ("", "\n### 开始"):
            self.pages["docs/zh-CN/Guide.md"] = self.to_en + "# 使用指南\n\n## 开始" + suffix
            errors, _, _ = self.inspect("")
            self.assertEqual(len(errors), 1)
            self.assertIn("different heading structure", errors[0])

    def test_valid_but_mismatched_guide_navigation(self):
        self.pages["docs/Guide.md"] += "\n[Next](#first-step-1)"
        for link in ("", "[下一步](#开始)", "[下一步](../Guide.md#first-step-1)"):
            with self.subTest(link=link):
                self.pages["docs/zh-CN/Guide.md"] = self.to_en + "# 使用指南\n\n## 开始\n\n## 开始\n" + link
                errors, _, _ = self.inspect("")
                self.assertEqual(len(errors), 1)
                self.assertIn("different local navigation", errors[0])

    def test_cross_file_navigation_checks_section_and_language(self):
        self.pages["docs/More.md"] = "# More\n[中文](zh-CN/More.md)\n[Next](Guide.md#first-step-1)"
        switch = "# 更多\n[English](../More.md)\n"
        self.pages["docs/zh-CN/More.md"] = switch + "[下一步](Guide.md#开始-1)"
        self.assertEqual(self.inspect("")[0], [])
        self.pages["docs/zh-CN/More.md"] = switch + "[下一步](Guide.md#开始)"
        errors, _, _ = self.inspect("")
        self.assertEqual(len(errors), 1)
        self.assertIn("different local navigation", errors[0])

    def test_shortcuts_commands_and_examples(self):
        for left, right in (("Ctrl+K", "Ctrl+N"), (r"flint a\|b", r"flint a\|c")):
            index = "| [English](docs/Guide.md) | [中文](docs/zh-CN/Guide.md) |\n"
            self.pages["README.zh-CN.md"] = index + f"| `{right}` | 功能 |"
            errors, _, _ = self.inspect(index + f"| `{left}` | Action |")
            self.assertEqual(len(errors), 1)
            self.assertIn("shortcuts or commands", errors[0])
        self.pages["README.zh-CN.md"] = index + "```sh\nflint sessions\n```"
        errors, _, _ = self.inspect(index + "```sh\nflint status\n```")
        self.assertEqual(len(errors), 1)
        self.assertIn("different command examples", errors[0])

    def test_bad_targets(self):
        for target in (
            "docs/guide.md", "missing", "docs/Guide.md#typo",
            "#not-here", "../outside.md", "%2e%2e/outside.md",
            "docs/Guide.md?plain=1#typo", "docs/Guide.md#%E9%94%99",
            "docs/%2E%2E%5C%2e%2e%5Coutside.md", "/outside.md",
            "docs/../../outside.md#heading", "&#46;&#46;/outside.md",
        ):
            with self.subTest(target=target):
                errors, _, count = self.inspect(f"\n[check]({target})")
                self.assertEqual(count, 3)
                self.assertEqual(len(errors), 1)
                self.assertTrue(errors[0].startswith("README.md:2:"))

    def test_nested_parentheses_and_escaped_examples(self):
        self.pages["guide(one(two)).md"] = "### `<SESSION>` usage"
        errors, _, count = self.inspect(
            r"\[literal](absent) [valid](guide(one(two)).md#session-usage)" "\n"
            r"[outside](../guide(one(two)).md)"
        )
        self.assertEqual((count, errors), (4, ["README.md:2: link outside repository"]))

    def test_multiline_and_undefined_references(self):
        errors, _, count = self.inspect(
            "[ok][Example] [one][]\n"
            "[example]:\n  docs/Guide.md#first-step\n"
            "[one]: ../outside.md\n"
            "![picture][unknown]\n"
            "`[sample][absent]`"
        )
        self.assertEqual(count, 4)
        self.assertEqual(errors, [
            "README.md:5: undefined link reference", "README.md:4: link outside repository",
        ])

    def test_mismatched_literals_and_remote_links(self):
        self.pages["docs/Guide.md"] += "\n`--text` [web](https://example.invalid/a)"
        self.pages["docs/zh-CN/Guide.md"] += "\n`--test` [网页](https://example.invalid/b)"
        errors, _, count = self.inspect("")
        self.assertEqual(count, 2)
        self.assertEqual([error.split(": ")[-1] for error in errors],
                         ["different external destinations", "different inline code"])

    def test_html_attributes_reference_definitions_and_directories(self):
        self.pages["other/README.md"] = '# Section\n<a name = "target"></a>'
        text = (
            "<a href = 'other#section'>Section</a>\n"
            "<a HREF=other/README.md#target>Jump</a>\n"
            '<img src = "photo%20(1).png">\n'
            "[ref]: <docs/Guide.md?view=1#first-step>\n"
            "<a href = docs/Guide.md#missing>Missing</a>\n"
            '<img src = "../outside.png">\n'
            "[bad]: docs/Guide.md#missing"
        )
        self.pages["README.md"] = text
        errors, _, count = validate(set(self.pages) | {"other", "photo (1).png"}, self.pages)
        self.assertEqual(count, 9)
        self.assertEqual(errors, [
            "README.md:5: missing anchor", "README.md:6: link outside repository",
            "README.md:7: missing anchor",
        ])

    def test_drive_and_file_links_are_not_external_web_links(self):
        for target in ("Z:/example", "Z%3A%5Cexample", "file:///example"):
            with self.subTest(target=target):
                errors, _, count = self.inspect(f"[link]({target})")
                self.assertEqual(count, 3)
                self.assertIn("README.md:1: link outside repository", errors)
                self.assertIn("README.md:1: local absolute path", errors)

    def test_examples_do_not_create_links_or_anchors(self):
        errors, _, count = self.inspect(
            "~~~md\n# Example\n[bad](missing.md)\n~~~\n"
            "`[ignore](missing)` <!-- [also](missing) -->\n"
            "[external](https://example.invalid) [check](#example)"
        )
        self.assertEqual(count, 3)
        self.assertEqual(errors, ["README.md:6: missing anchor"])

    def test_nested_backticks_and_comments_preserve_line_numbers(self):
        errors, _, count = self.inspect(
            "``example `[x](absent)``\n<!--\n# Hidden\n-->\n"
            "[bad](#hidden) [web](//example.invalid/page)"
        )
        self.assertEqual((count, errors), (3, ["README.md:5: missing anchor"]))

    def test_examples_cannot_hide_later_links(self):
        errors, _, count = self.inspect(
            "    [example](not-a-link)\n\n`<!--`\n"
            "<!--\n```\n-->\n[check](missing)"
        )
        self.assertEqual((count, errors), (3, ["README.md:7: missing link target or wrong case"]))

    def test_content_checks_cover_code_without_echoing_it(self):
        cases = [
            ("L" + str(2), "internal terminology"),
            ("4" + " KiB", "internal terminology"),
            ("三级" + "权限", "internal terminology"),
            ("INTERNAL" + ".md", "private document name"),
            ("HAND" + "OFF%2Emarkdown", "private document name"),
            ("TMP/" + "notes.md", "private document name"),
            ("TMP/" + "notes%2Fextra.markdown", "private document name"),
            ("Admin" + "istrator", "private account name"),
            ("admin&#105;" + "strator", "private account name"),
            ("管理" + "员", "private account name"),
            ("4&nbsp;" + "KiB", "internal terminology"),
            ("L&#x2d;" + "3", "internal terminology"),
            ("RiskLevel" + "1", "internal terminology"),
            ("Task" + "State.done", "internal terminology"),
            ("Desktop" + "ReplyExported", "internal terminology"),
            ("Awaiting" + "PlanApproval", "internal terminology"),
            ("三 级" + "审批", "internal terminology"),
            ("Back" + "log%2Emd", "private document name"),
            ("Spr" + "int #42", "internal iteration number"),
            ("aB" * 16 + "\u200b" + "8F" * 16, "full digest"),
            ("%26%2347%3B" + "Volumes%2Fsample", "local absolute path"),
            ("//" + "host/c$/example", "local absolute path"),
            (chr(92) * 2 + "host" + chr(92) + "share", "local absolute path"),
            ("Ｌ" + "３", "internal terminology"),
            ("Z" + ":" + chr(92) + "example", "local absolute path"),
            ("/" + "home" + "/example", "local absolute path"),
            ("%2F" + "Users%2Fexample", "local absolute path"),
            ("Bearer " + "x" * 12, "possible credential"),
        ]
        for sample, category in cases:
            errors, _, _ = self.inspect(f"```\n{sample}\n```")
            self.assertEqual(errors, [f"README.md:2: {category}"])

    def test_digest_exception_is_specific_to_the_vendored_citation(self):
        note = "Source: crates.io example, SHA-256\n`" + "a" * 64 + "`."
        self.pages["vendor/private-fs/FLINT-PATCH.md"] = note
        self.pages["vendor/example.md"] = note
        errors, _, _ = self.inspect(note)
        self.assertEqual(errors, ["README.md:2: full digest", "vendor/example.md:2: full digest"])

    def test_ordinary_prose_and_api_paths(self):
        errors, _, _ = self.inspect(
            "A basic calculation. `64 KiB` `/v1/models` `%LOCALAPPDATA%\\Flint` "
            "local user account, elevated account, administration, L10, CLI2, `~/.flint` "
            "and bearer authentication."
        )
        self.assertEqual(errors, [])


if __name__ == "__main__":
    unittest.main()
