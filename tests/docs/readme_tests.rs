// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! README contract and version consistency tests for qubit-dcl.

use std::fs;
use std::io;
use std::panic::catch_unwind;
use std::path::Path;

use serde_json::Value;

const CARGO_TOML: &str = include_str!("../../Cargo.toml");
const FEATURE_MATRIX: &str = include_str!("../../.infra/ci/cargo-matrix.json");
const README_EN: &str = include_str!("../../README.md");
const README_ZH: &str = include_str!("../../README.zh_CN.md");
const USER_GUIDE_EN: &str = include_str!("../../doc/user_guide.md");
const USER_GUIDE_ZH: &str = include_str!("../../doc/user_guide.zh_CN.md");

/// Verifies both README files document the supported public entry points while
/// leaving detailed lifecycle guidance to the user guides.
#[test]
fn test_readmes_document_final_public_api() {
    for readme in [README_EN, README_ZH] {
        assert!(readme.contains("DclExecutor::new"));
        assert!(!readme.contains("let executor = DclExecutor::builder"));
        assert!(readme.contains("executor.run("));
        assert!(readme.contains("LifecycleDclExecutor"));
        assert!(readme.contains("doc/user_guide"));
        assert!(!readme.contains("ExecutionReport"));
        assert!(!readme.contains("PreparationOutcome"));
        assert!(!readme.contains("ExecutionContext"));
        assert!(!readme.contains("ExecutionLogger"));
        assert!(!readme.contains("call_with"));
        assert!(!readme.contains("execute_with"));
    }
}

/// Verifies both user guides state the non-negotiable gate and lock contracts.
#[test]
fn test_user_guides_document_gate_and_lock_contracts() {
    let guide_en = USER_GUIDE_EN.split_whitespace().collect::<Vec<_>>().join(" ");
    let guide_zh = USER_GUIDE_ZH.split_whitespace().collect::<Vec<_>>().join(" ");

    assert!(guide_en.contains("Acquire load paired with Release store"));
    assert!(guide_en.contains("must not acquire the coordination lock"));
    assert!(guide_en.contains(concat!("`qubit_lock", "::Lock` represents an acquisition mode")));
    assert!(guide_en.contains("`read_lock()` adapter is shared"));
    assert!(guide_en.contains("paired write mode"));
    assert!(guide_en.contains("does not require at-most-once task execution"));
    assert!(guide_en.contains("owns neither the lock nor the business data"));
    assert!(guide_en.contains("exclusive mode"));
    assert!(guide_en.contains("same underlying lock"));

    assert!(guide_zh.contains("Acquire load 配对 Release store"));
    assert!(guide_zh.contains("predicate 不得获取"));
    assert!(guide_zh.contains("协调锁"));
    assert!(guide_zh.contains(concat!("`qubit_lock", "::Lock` 表示获取模式")));
    assert!(guide_zh.contains("`read_lock()` adapter 是共享的"));
    assert!(guide_zh.contains("配套 write mode"));
    assert!(guide_zh.contains("不要求 task 至多执行一次"));
    assert!(guide_zh.contains("不拥有锁或业务数据"));
    assert!(guide_zh.contains("排他模式"));
    assert!(guide_zh.contains("同一个底层锁"));
}

/// Verifies installation snippets use the package's current major/minor
/// version.
#[test]
fn test_readme_dependency_versions_match_package_version() {
    let package_version = extract_package_version(CARGO_TOML).expect("Cargo.toml should contain a package version");
    let package_major_minor =
        major_minor(package_version).expect("package version should contain major and minor components");
    let expected = format!("^{package_major_minor}");

    for readme in [README_EN, README_ZH] {
        let dependency_version =
            extract_dependency_version(readme).expect("README should contain a qubit-dcl dependency snippet");
        assert_eq!(dependency_version, expected);
    }
}

/// Verifies installation snippets identify parking-lot as an optional backend.
#[test]
fn test_readme_installation_snippets_declare_parking_lot() {
    let optional_en =
        h2_section(README_EN, "Optional Integrations").expect("English README should have optional integrations");
    let optional_zh = h2_section(README_ZH, "可选集成").expect("Chinese README should have optional integrations");

    assert!(optional_en.contains("parking_lot = \"0.12\""));
    assert!(optional_zh.contains("parking_lot = \"0.12\""));
}

#[test]
fn test_bilingual_docs_match_manifest_package_and_lock_versions() {
    let manifest = source_manifest();
    let package = extract_table_value(&manifest, "package", "version").expect("package version");
    let rust = extract_table_value(&manifest, "package", "rust-version").expect("rust-version");
    let lock = find_dependency_spec(&manifest, "qubit-lock").expect("qubit-lock dependency");
    let lock = quoted_value(lock, "version").expect("qubit-lock version");
    let package_major_minor = format!("^{}", major_minor(package).unwrap());

    let installation_en = h2_section(README_EN, "Installation").expect("English README installation section");
    let installation_zh = h2_section(README_ZH, "安装").expect("Chinese README installation section");
    assert!(installation_en.contains(&format!("Rust {rust}")));
    assert!(installation_zh.contains(&format!("Rust {rust}")));

    for readme in [README_EN, README_ZH] {
        assert!(
            readme.contains("img.shields.io/crates/v/qubit-dcl.svg"),
            "README should have the crates version badge"
        );
        assert!(
            readme.contains(&format!("rust-{rust}+-blue.svg")),
            "README Rust badge should match {rust}"
        );
        assert!(readme.contains(&format!("qubit-dcl = \"{package_major_minor}\"")));
        assert!(
            readme.contains("qubit-lock"),
            "README should document the lock integration"
        );
    }
    for guide in [USER_GUIDE_EN, USER_GUIDE_ZH] {
        assert!(
            guide.contains(&format!("qubit-dcl {package_major_minor}")),
            "guide package version should match {package}"
        );
        assert!(
            guide.contains(&format!("Rust {rust}")),
            "guide Rust version should match {rust}"
        );
        assert!(guide.contains(&format!(
            "qubit-lock = {{ version = \"{}\"",
            lock.trim_start_matches('^')
        )));
    }
}

/// Verifies README and user guides link the related Qubit crates.
#[test]
fn test_readmes_document_qubit_ecosystem_links() {
    for document in [README_EN, README_ZH, USER_GUIDE_EN, USER_GUIDE_ZH] {
        assert!(document.contains("https://github.com/qubit-ltd/rs-atomic"));
        assert!(document.contains("https://github.com/qubit-ltd/rs-lock"));
    }
    for readme in [README_EN, README_ZH] {
        assert!(readme.contains("https://github.com/qubit-ltd/rs-dcl"));
    }
}

/// Verifies README installation sections stay minimal while optional
/// integrations remain discoverable.
#[test]
fn test_readmes_separate_minimal_and_optional_dependencies() {
    let manifest = source_manifest();
    let package_major_minor = major_minor(extract_package_version(&manifest).unwrap()).unwrap();
    let package_major_minor = format!("^{package_major_minor}");
    for (readme, installation, optional) in [
        (README_EN, "Installation", "Optional Integrations"),
        (README_ZH, "安装", "可选集成"),
    ] {
        let installation = h2_section(readme, installation).expect("README should have an installation section");
        assert!(installation.contains(&format!("qubit-dcl = \"{package_major_minor}\"")));
        assert!(!installation.contains("qubit-atomic"));
        assert!(!installation.contains("qubit-lock ="));
        assert!(!installation.contains("parking_lot ="));

        let optional = h2_section(readme, optional).expect("README should have an optional integrations section");
        assert!(optional.contains("qubit-atomic"));
        assert!(optional.contains("qubit-lock"));
        assert!(optional.contains("parking_lot = \"0.12\""));
    }
}

/// Verifies both user guides cover every stable outcome and panic type.
#[test]
fn test_user_guides_cover_stable_outcome_and_panic_types() {
    for guide in [USER_GUIDE_EN, USER_GUIDE_ZH] {
        for symbol in [
            "ExecutionOutcome",
            "LifecycleOutcome",
            "FinalizationOutcome",
            "RollbackCause",
            "CapturedLifecycleOutcome",
            "CapturedFinalizationOutcome",
            "PanicInfo",
            "PanicPhase",
        ] {
            assert!(guide.contains(symbol), "missing {symbol}");
        }
    }
}

/// Verifies the optional parking-lot lock implementation remains opt-in.
#[test]
fn test_manifest_exposes_parking_lot_as_an_opt_in_feature() {
    let manifest = source_manifest();
    assert!(manifest.contains("[features]\ndefault = []"));
    assert!(manifest.contains("parking-lot = [\"qubit-lock/parking-lot\"]"));
    let dependency = find_dependency_spec(&manifest, "qubit-lock").expect("Cargo.toml should declare qubit-lock");
    assert!(dependency.contains("default-features = false"));
    assert!(quoted_value(dependency, "version").is_some());
    assert!(!dependency.contains("path =") || dependency.contains("path = \"../rs-lock\""));
}

/// Verifies the manifest retains qubit-lock as its required runtime dependency.
#[test]
fn test_manifest_uses_only_required_qubit_dependencies() {
    let manifest = source_manifest();
    assert!(find_dependency_spec(&manifest, "qubit-function").is_none());

    let lock = find_dependency_spec(&manifest, "qubit-lock").expect("Cargo.toml should declare qubit-lock");
    assert!(quoted_value(lock, "version").is_some());
    assert!(!lock.contains("path =") || lock.contains("path = \"../rs-lock\""));
}

fn source_manifest() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    match fs::read_to_string(root.join("Cargo.toml.orig")) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => CARGO_TOML.to_owned(),
        Err(error) => panic!("cannot read source manifest: {error}"),
    }
}

/// Verifies optional integrations and the runtime lock dependency are described
/// separately.
#[test]
fn test_readmes_align_lock_feature_and_dependency_versions() {
    for readme in [README_EN, README_ZH] {
        let package_major_minor = major_minor(extract_package_version(CARGO_TOML).unwrap()).unwrap();
        let package = format!("^{package_major_minor}");
        assert!(readme.contains(&format!(
            "qubit-dcl = {{ version = \"{package}\", features = [\"parking-lot\"] }}"
        )));
        assert!(readme.contains(&format!("qubit-dcl = \"{package}\"")));
    }
    for guide in [USER_GUIDE_EN, USER_GUIDE_ZH] {
        assert!(
            guide.contains("qubit-atomic = \"0.19\""),
            "optional qubit-atomic integration version"
        );
        let lock = find_dependency_spec(CARGO_TOML, "qubit-lock").unwrap();
        assert!(guide.contains(&format!(
            "qubit-lock = {{ version = \"{}\", default-features = false }}",
            quoted_value(lock, "version").unwrap().trim_start_matches('^')
        )));
    }
}

/// Verifies the CI feature matrix tests both the minimal and parking-lot lock
/// backends.
#[test]
fn test_feature_matrix_covers_minimal_and_parking_lot_backends() {
    let matrix: Value = serde_json::from_str(FEATURE_MATRIX).expect("feature matrix should be valid JSON");
    assert_feature_matrix_contract(&matrix);
}

/// Checks required backend configurations independently of JSON formatting.
fn assert_feature_matrix_contract(matrix: &Value) {
    assert_eq!(matrix["version"], 1, "matrix version should be supported");
    let checks = matrix["checks"].as_array().expect("checks should be an array");
    for name in ["base-locks", "parking-lot-locks", "all-features"] {
        let matching = checks.iter().filter(|check| check["name"] == name).collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "matrix should contain exactly one {name}");
        let check = matching[0];
        match name {
            "base-locks" => {
                assert_eq!(check["defaultFeatures"], false, "base-locks should disable defaults");
                assert_eq!(check["features"], serde_json::json!([]));
                assert!(check.get("allFeatures").is_none_or(|value| value == false));
            }
            "parking-lot-locks" => {
                assert_eq!(
                    check["defaultFeatures"], false,
                    "parking-lot-locks should disable defaults"
                );
                assert_eq!(check["features"], serde_json::json!(["parking-lot"]));
                assert!(check.get("allFeatures").is_none_or(|value| value == false));
            }
            "all-features" => assert_eq!(check["allFeatures"], true),
            _ => unreachable!("required names are fixed"),
        }
        let commands = check["commands"].as_array().expect("commands should be an array");
        for command in ["test", "doc", "doc-test", "clippy"] {
            assert!(
                commands.iter().any(|value| value == command),
                "{name} should run {command}"
            );
        }
    }
}

/// Verifies equivalent formatting and check order preserve the contract.
#[test]
fn test_feature_matrix_contract_accepts_equivalent_serializations() {
    let mut matrix: Value = serde_json::from_str(FEATURE_MATRIX).expect("matrix should parse");
    matrix["checks"]
        .as_array_mut()
        .expect("checks should be an array")
        .reverse();
    for serialized in [
        serde_json::to_string(&matrix).expect("compact matrix should serialize"),
        serde_json::to_string_pretty(&matrix).expect("pretty matrix should serialize"),
    ] {
        let parsed: Value = serde_json::from_str(&serialized).expect("serialized matrix should parse");
        assert_feature_matrix_contract(&parsed);
    }
}

/// Verifies globally present fields cannot hide a broken required entry.
#[test]
fn test_feature_matrix_contract_rejects_invalid_entries() {
    let original: Value = serde_json::from_str(FEATURE_MATRIX).expect("matrix should parse");
    let base = original["checks"]
        .as_array()
        .expect("checks should be an array")
        .iter()
        .position(|check| check["name"] == "base-locks")
        .expect("base entry should exist");
    let parking = original["checks"]
        .as_array()
        .expect("checks should be an array")
        .iter()
        .position(|check| check["name"] == "parking-lot-locks")
        .expect("parking entry should exist");

    let mut swapped = original.clone();
    swapped["checks"][base]["features"] = serde_json::json!(["parking-lot"]);
    swapped["checks"][parking]["features"] = serde_json::json!([]);
    let mut missing_command = original.clone();
    missing_command["checks"][parking]["commands"]
        .as_array_mut()
        .expect("commands should be an array")
        .retain(|value| value != "clippy");
    let mut missing_entry = original.clone();
    missing_entry["checks"]
        .as_array_mut()
        .expect("checks should be an array")
        .remove(base);
    let mut duplicate_entry = original.clone();
    duplicate_entry["checks"]
        .as_array_mut()
        .expect("checks should be an array")
        .push(original["checks"][base].clone());
    for invalid in [swapped, missing_command, missing_entry, duplicate_entry] {
        assert!(catch_unwind(|| assert_feature_matrix_contract(&invalid)).is_err());
    }
}

/// Verifies public documentation does not retain migration guidance.
#[test]
fn test_public_docs_omit_migration_guidance() {
    for document in [README_EN, README_ZH, USER_GUIDE_EN, USER_GUIDE_ZH] {
        assert!(!document.contains("migration"));
        assert!(!document.contains("迁移"));
    }
}

/// Verifies README files route readers to the matching-language user guide and
/// both guides cover the public executor and outcome types.
#[test]
fn test_readmes_link_user_guides() {
    assert!(README_EN.contains("doc/user_guide.md"));
    assert!(README_ZH.contains("doc/user_guide.zh_CN.md"));

    for guide in [USER_GUIDE_EN, USER_GUIDE_ZH] {
        assert!(guide.contains("DclExecutor"));
        assert!(guide.contains("LifecycleDclExecutor"));
        assert!(guide.contains("ExecutionOutcome"));
        assert!(guide.contains("LifecycleOutcome"));
        assert!(guide.contains("PanicPhase"));
    }
}

/// Verifies the required final four H2 sections are the last H2 headings in
/// both README files.
#[test]
fn test_readmes_end_with_required_sections() {
    assert_eq!(
        final_h2_headings(README_EN),
        ["Testing", "License", "Contributing", "Author"]
    );
    assert_eq!(final_h2_headings(README_ZH), ["测试", "许可证", "贡献", "作者"]);
}

/// Extracts the package version from the `[package]` table.
///
/// # Parameters
///
/// * `content` - Cargo manifest contents.
///
/// # Returns
///
/// The first quoted package version, or `None` when absent.
fn extract_package_version(content: &str) -> Option<&str> {
    extract_table_value(content, "package", "version")
}

fn extract_table_value<'a>(content: &'a str, table: &str, key: &str) -> Option<&'a str> {
    let mut in_table = false;
    for line in content.lines() {
        if let Some(name) = line.trim().strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            in_table = name == table;
        } else if in_table && let Some(value) = line.trim().strip_prefix(&format!("{key} = \"")) {
            return value.strip_suffix('"');
        }
    }
    None
}

fn quoted_value<'a>(spec: &'a str, key: &str) -> Option<&'a str> {
    spec.split(&format!("{key} = \"")).nth(1)?.split('"').next()
}

/// Finds the inline dependency specification for a package.
///
/// # Parameters
///
/// * `content` - Cargo manifest contents.
/// * `package` - Dependency package name.
///
/// # Returns
///
/// The right-hand side of the matching dependency declaration, or `None` when
/// the package is absent.
fn find_dependency_spec<'a>(content: &'a str, package: &str) -> Option<&'a str> {
    content
        .lines()
        .find_map(|line| line.strip_prefix(package)?.strip_prefix(" = "))
}

/// Extracts the qubit-dcl version from a README dependency snippet.
///
/// # Parameters
///
/// * `content` - README contents.
///
/// # Returns
///
/// The quoted dependency version, or `None` when absent.
fn extract_dependency_version(content: &str) -> Option<&str> {
    content
        .lines()
        .find_map(|line| line.trim().strip_prefix("qubit-dcl = \"")?.strip_suffix('"'))
}

/// Returns the `major.minor` prefix of a dotted version.
///
/// # Parameters
///
/// * `version` - Dotted semantic version.
///
/// # Returns
///
/// The borrowed prefix through the minor component, or `None` when the input
/// has fewer than two components.
fn major_minor(version: &str) -> Option<&str> {
    let first_dot = version.find('.')?;
    let remaining = &version[first_dot + 1..];
    let second_dot = remaining.find('.')? + first_dot + 1;
    Some(&version[..second_dot])
}

/// Returns the final four level-two Markdown headings.
///
/// # Parameters
///
/// * `content` - README contents.
///
/// # Returns
///
/// Four headings in document order.
fn final_h2_headings(content: &str) -> [&str; 4] {
    let headings = content
        .lines()
        .filter_map(|line| line.strip_prefix("## "))
        .collect::<Vec<_>>();
    headings[headings.len() - 4..]
        .try_into()
        .expect("README should contain at least four H2 headings")
}

/// Returns the content of a named level-two Markdown section.
///
/// # Parameters
///
/// * `content` - Markdown document contents.
/// * `heading` - Heading text without the `## ` prefix.
///
/// # Returns
///
/// The section body up to the next level-two heading, or `None` when absent.
fn h2_section<'a>(content: &'a str, heading: &str) -> Option<&'a str> {
    let marker = format!("## {heading}\n");
    let start = content.find(&marker)? + marker.len();
    let remainder = &content[start..];
    let end = remainder.find("\n## ").unwrap_or(remainder.len());
    Some(&remainder[..end])
}
