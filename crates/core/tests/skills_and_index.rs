use flint_core::{
    skills::{
        SkillError, SkillSource, discover_skills, discover_user_skills, load_discovered_skill,
        load_skill_body,
    },
    workspace_index::search_workspace_entries,
};
use std::{fs, io, path::Path};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const HEADER: &str = "---\nname: review\ndescription: Review changes\n---\n";

fn fixture() -> io::Result<tempfile::TempDir> {
    // The system temporary path may have a linked ancestor on macOS.
    #[cfg(unix)]
    {
        tempfile::tempdir_in(fs::canonicalize(std::env::temp_dir())?)
    }
    #[cfg(not(unix))]
    tempfile::tempdir()
}

fn put(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("fixture has a parent"))?;
    fs::write(path, contents)
}

#[test]
fn discovery_is_source_scoped_and_body_is_loaded_on_demand() -> TestResult {
    let temp = fixture()?;
    let root = temp.path().join("workspace");
    let user = temp.path().join("user");
    let local = root.join(".flint/skills/本地/SKILL.md");
    let header = concat!(
        "\u{feff}---\r\n# comment\r\nname: review\r\ndescription: 'Review: #1'\r\n",
        "tags: [Rust, \"code, review\", 'it''s'] # list\r\n",
        "triggers:\r\n  - /review\r\n  - \"@review\"\r\n---\r\n"
    );
    put(&local, format!("{header}Initial"))?;
    put(&user.join("conflict/SKILL.md"), format!("{HEADER}User"))?;
    put(
        &user.join("extra/SKILL.md"),
        "---\nname: extra\ndescription: More # comment\n---\nUser body",
    )?;
    put(&root.join(".flint/skills/nested/deep/SKILL.md"), HEADER)?;
    let result = discover_skills(&root, Some(&user))?;
    assert_eq!(result.skills.len(), 2);
    assert_eq!(result.diagnostics.len(), 1);
    let extra = &result.skills[0];
    assert_eq!(extra.source, SkillSource::User);
    assert_eq!(extra.description, "More");
    assert_eq!(
        load_skill_body(&root, Some(&user), extra.source, &extra.relative_path)?,
        "User body"
    );
    assert!(matches!(
        load_skill_body(&root, None, extra.source, &extra.relative_path),
        Err(SkillError::InvalidPath)
    ));
    let meta = &result.skills[1];
    assert_eq!(meta.source, SkillSource::Workspace);
    assert_eq!(meta.relative_path, "本地/SKILL.md");
    assert_eq!(meta.name, "review");
    assert_eq!(meta.description, "Review: #1");
    assert_eq!(meta.tags, ["Rust", "code, review", "it's"]);
    assert_eq!(meta.triggers, ["/review", "@review"]);
    assert_eq!(meta.size_bytes, fs::metadata(&local)?.len());
    assert!(result.diagnostics.iter().any(|d| {
        d.source == SkillSource::User
            && d.relative_path.as_deref() == Some("conflict/SKILL.md")
            && matches!(d.error, SkillError::Shadowed)
    }));
    let body = "\r\n# Updated\r\n---\r\n  Keep whitespace\r\n";
    fs::write(&local, format!("{header}{body}"))?;
    assert_eq!(
        load_skill_body(&root, None, meta.source, &meta.relative_path)?,
        body
    );
    assert_eq!(discover_skills(&root, None)?.skills.len(), 1);
    Ok(())
}

#[test]
fn malformed_headers_do_not_hide_valid_neighbors() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let dir = root.join(".flint/skills");
    assert!(discover_skills(root, None)?.skills.is_empty());
    put(&dir.join("valid/SKILL.md"), HEADER)?;
    let invalid = [
        "name: test\ndescription: ok\n---",
        "---\nname: test\ndescription: ok\n",
        "---\nname: test\n---",
        "---\ndescription: valid\n---",
        "---\nname: test\nname: second\ndescription: ok\n---",
        "---\nname: ''\ndescription: ok\n---",
        "---\nname: test\ndescription: \"unterminated\n---",
        "---\nname: test\ndescription: ok\ntags: [one, two\n---",
        "---\nname: test\ndescription: ok\ntriggers: [a,,b]\n---",
        "---\nname: test\ndescription: ok\nsomething broken\n---",
    ];
    for (i, text) in invalid.iter().enumerate() {
        put(&dir.join(format!("bad{i}/SKILL.md")), text)?;
    }
    put(&dir.join("encoding/SKILL.md"), b"---\nname: \xff\n---\n")?;
    let found = discover_skills(root, None)?;
    assert_eq!(found.skills.len(), 1);
    assert_eq!(found.diagnostics.len(), invalid.len() + 1);
    assert_eq!(
        found
            .diagnostics
            .iter()
            .filter(|d| matches!(d.error, SkillError::InvalidFrontmatter(_)))
            .count(),
        invalid.len()
    );
    assert!(
        found
            .diagnostics
            .iter()
            .any(|d| matches!(d.error, SkillError::InvalidUtf8))
    );
    let mut data = HEADER.as_bytes().to_vec();
    data.push(0xff);
    fs::write(dir.join("valid/SKILL.md"), data)?;
    assert_eq!(discover_skills(root, None)?.skills.len(), 1);
    assert!(matches!(
        load_skill_body(root, None, SkillSource::Workspace, "valid/SKILL.md"),
        Err(SkillError::InvalidUtf8)
    ));
    Ok(())
}

#[test]
fn size_and_combined_scan_budgets_are_hard_limits() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let dir = root.join(".flint/skills");
    let path = dir.join("first/SKILL.md");
    let full = format!("{HEADER}{}", "x".repeat(64 * 1024 - HEADER.len()));
    put(&path, &full)?;
    let result = discover_skills(root, None)?;
    let meta = &result.skills[0];
    assert_eq!(meta.size_bytes, 64 * 1024);
    assert_eq!(
        load_skill_body(root, None, meta.source, &meta.relative_path)?.len(),
        full.len() - HEADER.len()
    );
    fs::write(&path, format!("{full}x"))?;
    assert!(matches!(
        load_skill_body(root, None, meta.source, &meta.relative_path),
        Err(SkillError::TooLarge)
    ));
    let result = discover_skills(root, None)?;
    assert!(result.skills.is_empty());
    assert!(matches!(result.diagnostics[0].error, SkillError::TooLarge));
    for index in 0..127 {
        put(
            &dir.join(format!("item{index}/SKILL.md")),
            HEADER.replace("review", &format!("item{index}")),
        )?;
    }
    let user = root.join("user");
    put(&user.join("overflow/SKILL.md"), HEADER)?;
    let result = discover_skills(root, Some(&user))?;
    assert_eq!(result.skills.len(), 127);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.source == SkillSource::User && matches!(d.error, SkillError::ScanLimit))
    );
    Ok(())
}

#[test]
fn parent_components_are_rejected_before_root_normalization() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    put(&root.join(".flint/skills/local/SKILL.md"), HEADER)?;
    let indirect = root.join(".flint").join("..");
    assert_eq!(
        paths(&indirect, "").expect_err("parent component").kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(discover_skills(&indirect, None).is_err());
    assert!(load_skill_body(&indirect, None, SkillSource::Workspace, "local/SKILL.md").is_err());
    Ok(())
}

#[test]
fn invocation_requires_the_discovered_header_even_if_size_is_unchanged() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let path = root.join(".flint/skills/local/SKILL.md");
    put(&path, format!("{HEADER}first"))?;
    let meta = discover_skills(root, None)?.skills.remove(0);
    assert_eq!(load_discovered_skill(root, None, &meta)?, "first");
    put(
        &path,
        format!("{}other", HEADER.replace("review", "report")),
    )?;
    assert_eq!(meta.size_bytes, fs::metadata(path)?.len());
    assert!(matches!(
        load_discovered_skill(root, None, &meta),
        Err(SkillError::InvalidPath)
    ));
    Ok(())
}

#[test]
fn body_identifier_is_one_folder_and_a_fixed_leaf() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    put(&root.join(".flint/skills/good/SKILL.md"), HEADER)?;
    for id in [
        "",
        "SKILL.md",
        "/SKILL.md",
        "../SKILL.md",
        "./SKILL.md",
        "/good/SKILL.md",
        "a/../good/SKILL.md",
        "a\\..\\good/SKILL.md",
        "good/other.md",
        "C:good/SKILL.md",
        "good/SKILL.md:stream",
        "good./SKILL.md",
        "good /SKILL.md",
        "good:stream/SKILL.md",
        "..\\good/SKILL.md",
        ".GiT/SKILL.md",
    ] {
        assert!(
            matches!(
                load_skill_body(root, None, SkillSource::Workspace, id),
                Err(SkillError::InvalidPath)
            ),
            "{id}"
        );
    }
    Ok(())
}

#[test]
fn large_inline_lists_and_same_source_duplicates_are_deterministic() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let dir = root.join(".flint/skills");
    put(&dir.join("second/SKILL.md"), HEADER)?;
    let tags = "rust, ".repeat(10_000);
    put(
        &dir.join("first/SKILL.md"),
        format!("---\nname: review\ndescription: Many tags\ntags: [{tags}last]\n---\n"),
    )?;
    let result = discover_skills(root, None)?;
    assert_eq!(result.skills.len(), 1);
    assert_eq!(result.skills[0].relative_path, "first/SKILL.md");
    assert_eq!(result.skills[0].tags.len(), 10_001);
    assert!(matches!(result.diagnostics[0].error, SkillError::Shadowed));
    Ok(())
}

fn paths(root: &Path, query: &str) -> io::Result<Vec<String>> {
    Ok(search_workspace_entries(root, query, 100)?
        .into_iter()
        .map(|e| e.relative_path)
        .collect())
}

#[test]
fn ranks_filename_then_path_then_subsequence_and_clamps_limits() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    for path in [
        "lib/abc",
        "abc-zone/child",
        "xABC.txt",
        "a_b_c",
        "a/b/c",
        "src/你好.rs",
    ] {
        put(&root.join(path), "")?;
    }
    assert_eq!(
        paths(root, "ABC")?,
        [
            "lib/abc",
            "abc-zone",
            "xABC.txt",
            "abc-zone/child",
            "a_b_c",
            "a/b/c"
        ]
    );
    assert!(search_workspace_entries(root, "abc", 2)?[1].is_dir);
    assert_eq!(paths(root, "src\\你")?, ["src/你好.rs"]);
    assert!(paths(root, "missing")?.is_empty());
    for i in 0..120 {
        put(&root.join(format!("abc-{i}.rs")), "")?;
    }
    assert_eq!(
        search_workspace_entries(root, "abc", 0)?[0].relative_path,
        "lib/abc"
    );
    assert_eq!(search_workspace_entries(root, "abc", 0)?.len(), 1);
    let hits = search_workspace_entries(root, "", usize::MAX)?;
    assert_eq!(hits.len(), 100);
    assert_eq!(hits, search_workspace_entries(root, "", 100)?);
    Ok(())
}

#[test]
fn ignores_are_layered_anchored_and_prune_excluded_parents() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    put(
        &root.join(".gitignore"),
        concat!(
            "\u{feff}# root\r\n*.tmp\r\nblocked/\r\n!blocked/visible\r\n/root-only\r\n",
            "src/**/hidden?.rs\nassets/**\n\\!literal\n\\#literal\nfile[0-9].log\n",
        ),
    )?;
    put(&root.join("src/.gitignore"), "!keep.tmp\n/sub/local\n")?;
    put(&root.join("src/sub/.gitignore"), "keep.tmp\n!show.tmp\n")?;
    for hidden in [
        "blocked/visible",
        "root-only",
        "src/hidden1.rs",
        "src/sub/hidden2.rs",
        "src/sub/local",
        "src/sub/keep.tmp",
        "sibling/keep.tmp",
        "assets/file.txt",
        "assets/sub/file.txt",
        "!literal",
        "#literal",
        "file3.log",
    ] {
        put(&root.join(hidden), "")?;
    }
    let visible = [
        "src/keep.tmp",
        "src/sub/show.tmp",
        "src/root-only",
        "sibling/sub/local",
        "filex.log",
    ];
    for file in visible {
        put(&root.join(file), "")?;
    }
    let hits = search_workspace_entries(root, "", 100)?;
    let mut files = hits
        .iter()
        .filter(|entry| !entry.is_dir && !entry.relative_path.ends_with(".gitignore"))
        .map(|entry| entry.relative_path.as_str())
        .collect::<Vec<_>>();
    files.sort_unstable();
    let mut expected = visible;
    expected.sort_unstable();
    assert_eq!(files, expected);
    assert!(!hits.iter().any(|e| e.relative_path == "blocked"));
    Ok(())
}

#[test]
fn git_wildcards_distinguish_recursive_components_from_ordinary_stars() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    put(
        &root.join(".gitignore"),
        concat!(
            "note**.tmp\nsrc/**/ignored.txt\n**/generated/**\n",
            "logs/*/error.log\nout[^0-9].txt\nfile\\ name\n",
        ),
    )?;
    for file in [
        "notes.tmp",
        "src/ignored.txt",
        "src/lib/ignored.txt",
        "generated/hidden",
        "src/generated/hidden",
        "logs/one/error.log",
        "outx.txt",
        "file name",
        "logs/one/two/error.log",
        "out2.txt",
        "other/ignored.txt",
    ] {
        put(&root.join(file), "")?;
    }
    let mut files = search_workspace_entries(root, "", 100)?
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.relative_path)
        .collect::<Vec<_>>();
    files.sort_unstable();
    assert_eq!(
        files,
        [
            ".gitignore",
            "logs/one/two/error.log",
            "other/ignored.txt",
            "out2.txt"
        ]
    );
    Ok(())
}

#[test]
fn hard_exclusions_survive_negated_rules() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    put(&root.join(".gitignore"), "!*\n!**/*\n")?;
    for dir in [
        ".git",
        ".GiT",
        "target",
        "node_modules",
        "build",
        "dist",
        ".venv",
        concat!(".s", "sh"),
        concat!(".E", "nv.local"),
        concat!("sign.P", "EM"),
    ] {
        put(&root.join("src").join(dir).join("inside"), "")?;
    }
    for file in [
        ".git",
        concat!(".e", "nv"),
        concat!(".E", "NV.local"),
        concat!("id_", "rsa"),
        concat!("id_", "ed25519"),
        concat!("server.p", "em"),
        concat!("test.k", "ey"),
        concat!("sign.p", "12"),
        concat!("sign.p", "fx"),
        concat!("creden", "tials.json"),
        concat!(".npm", "rc"),
    ] {
        put(&root.join(file), "")?;
    }
    put(&root.join("src/safe.rs"), "")?;
    let mut hits = paths(root, "")?;
    hits.sort_unstable();
    assert_eq!(hits, [".gitignore", "src", "src/safe.rs"]);
    Ok(())
}

#[test]
fn protected_folders_stay_out_of_skill_catalogs_and_explicit_reads() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let skills = root.join(".flint/skills");
    put(&skills.join("allowed/SKILL.md"), HEADER)?;
    for name in [".GiT", concat!(".s", "sh"), concat!(".E", "NV.test")] {
        let id = format!("{name}/SKILL.md");
        put(&skills.join(&id), HEADER.replace("review", name))?;
        for source in [SkillSource::Workspace, SkillSource::User] {
            assert!(matches!(
                load_skill_body(root, Some(&skills), source, &id),
                Err(SkillError::InvalidPath)
            ));
        }
        let nested = skills.join(name).join("nested");
        put(&nested.join(".flint/skills/item/SKILL.md"), HEADER)?;
        assert_eq!(
            paths(&nested, "").expect_err("protected ancestor").kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(discover_skills(&nested, None).is_err());
        assert!(load_skill_body(&nested, None, SkillSource::Workspace, "item/SKILL.md").is_err());
        let user = nested.join(".flint/skills");
        assert!(discover_user_skills(&user)?.skills.is_empty());
        assert!(load_skill_body(root, Some(&user), SkillSource::User, "item/SKILL.md").is_err());
    }
    for catalog in [discover_skills(root, None)?, discover_user_skills(&skills)?] {
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].relative_path, "allowed/SKILL.md");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn index_does_not_offer_ambiguous_portable_paths() -> TestResult {
    let temp = fixture()?;
    for path in [
        "ok.rs",
        "..\\outside",
        ".git\\config",
        "C:alias",
        ".Git. /hidden",
    ] {
        put(&temp.path().join(path), "")?;
    }
    assert_eq!(paths(temp.path(), "")?, ["ok.rs"]);
    Ok(())
}

#[test]
fn traversal_rejects_deep_trees_and_oversize_or_invalid_ignore_files() -> TestResult {
    let temp = fixture()?;
    let root = temp.path();
    let rules = root.join(".gitignore");
    for content in [vec![0xff], vec![b'#'; 4097], vec![b'\n'; 256 * 1024 + 1]] {
        put(&rules, content)?;
        assert_eq!(
            paths(root, "").expect_err("invalid rules").kind(),
            io::ErrorKind::InvalidData
        );
    }
    put(&rules, "")?;
    let deep = root.join("d/".repeat(128));
    fs::create_dir_all(deep)?;
    assert_eq!(
        paths(root, "").expect_err("depth cap").kind(),
        io::ErrorKind::InvalidData
    );
    Ok(())
}

#[cfg(unix)]
use std::os::unix::fs::symlink as link_file;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as link_file;

fn link_directory(base: &Path, link: &str, target: &str) -> io::Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join(target), base.join(link))?;
    #[cfg(windows)]
    {
        let result = std::process::Command::new("cmd.exe")
            .current_dir(base)
            .args([
                "/D",
                "/C",
                "mklink",
                "/J",
                &link.replace('/', "\\"),
                &target.replace('/', "\\"),
            ])
            .output()?;
        assert!(result.status.success(), "could not create a test junction");
    }
    Ok(())
}

#[test]
fn replacement_links_and_linked_roots_are_rejected_at_both_stages() -> TestResult {
    let temp = fixture()?;
    let base = temp.path();
    let root = base.join("work");
    let dir = root.join(".flint/skills");
    let outside = base.join("outside/SKILL.md");
    put(&outside, format!("{HEADER}Outside"))?;
    put(&dir.join("local/SKILL.md"), HEADER)?;
    let found = discover_skills(&root, None)?;
    let meta = &found.skills[0];
    fs::rename(dir.join("local"), base.join("old"))?;
    link_directory(base, "work/.flint/skills/local", "outside")?;
    assert!(load_discovered_skill(&root, None, meta).is_err());
    fs::create_dir(dir.join("alias"))?;
    link_file(&outside, dir.join("alias/SKILL.md"))?;
    fs::create_dir(dir.join("hard"))?;
    put(&base.join("other-file"), HEADER)?;
    fs::hard_link(base.join("other-file"), dir.join("hard/SKILL.md"))?;
    let found = discover_skills(&root, None)?;
    assert!(found.skills.is_empty());
    assert_eq!(found.diagnostics.len(), 3);
    for id in [&*meta.relative_path, "alias/SKILL.md", "hard/SKILL.md"] {
        assert!(load_skill_body(&root, None, meta.source, id).is_err());
    }

    fs::create_dir(base.join("other"))?;
    put(&base.join("external/skills/test/SKILL.md"), HEADER)?;
    link_directory(base, "other/.flint", "external")?;
    let user = base.join("other/.flint/skills");
    let result = discover_skills(&base.join("other"), Some(&user))?;
    assert!(result.skills.is_empty());
    assert_eq!(result.diagnostics.len(), 2);
    for source in [SkillSource::Workspace, SkillSource::User] {
        assert!(
            load_skill_body(&base.join("other"), Some(&user), source, "test/SKILL.md").is_err()
        );
    }
    Ok(())
}

#[test]
fn index_filters_hard_links_before_ranking_and_refuses_linked_rules() -> TestResult {
    let temp = fixture()?;
    let base = temp.path();
    let root = base.join("workspace");
    put(&root.join("report.txt"), "visible")?;
    put(&base.join("outside"), "!report\n")?;
    fs::hard_link(base.join("outside"), root.join("report"))?;
    assert_eq!(paths(&root, "")?, ["report.txt"]);
    assert_eq!(
        search_workspace_entries(&root, "report", 1)?[0].relative_path,
        "report.txt"
    );
    fs::hard_link(base.join("outside"), root.join(".gitignore"))?;
    assert_eq!(
        paths(&root, "").expect_err("linked ignore file").kind(),
        io::ErrorKind::PermissionDenied
    );
    Ok(())
}

#[test]
fn index_skips_file_directory_and_ignore_links_even_when_negated() -> TestResult {
    let temp = fixture()?;
    let base = temp.path();
    let root = base.join("work");
    put(&root.join(".gitignore"), "*.tmp\n!alias\n!escape/\n")?;
    put(&root.join("src/hidden.tmp"), "")?;
    put(&root.join("src/keep.rs"), "")?;
    put(&base.join("outside/surprise"), "!hidden.tmp\n")?;
    link_file(base.join("outside/surprise"), root.join("alias"))?;
    link_file(base.join("outside/surprise"), root.join("src/.gitignore"))?;
    link_directory(base, "work/escape", "outside")?;
    link_directory(base, "work/loop", "work")?;
    let mut hits = paths(&root, "")?;
    hits.sort_unstable();
    assert_eq!(hits, [".gitignore", "src", "src/keep.rs"]);
    assert!(paths(&root.join("escape"), "").is_err());
    put(
        &base.join("outside/nested/.flint/skills/item/SKILL.md"),
        HEADER,
    )?;
    let linked = root.join("escape/nested");
    assert!(paths(&linked, "").is_err());
    assert!(discover_skills(&linked, None).is_err());
    assert!(load_skill_body(&linked, None, SkillSource::Workspace, "item/SKILL.md").is_err());
    Ok(())
}
