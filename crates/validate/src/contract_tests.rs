//! The generated register, its rejection paths, and the sealed-authority boundary audit run with
//! the ordinary validator tests.
//!
//! **Capability boundary model**: Rust module visibility, type privacy, and invariant `'scope`
//! lifetime branding (`package::authority`) are the actual capability boundary — check modules
//! outside `package::authority` never receive raw outer-ZIP bytes or private `SealedPackage`
//! internals, and cannot forge branded handles or scope witnesses. This test file audits two
//! complementary invariants using Rust lexical tokenization (`proc_macro2` + `litrs`, dev-deps
//! only — no comment-stripping substring scanners):
//! 1. The `pub` surface of `src/package/authority.rs` (private internals stay private, and
//!    `SealedPackage` exposes zero `pub` fields), plus the closed-shape raw-token audit of the
//!    `package::authority::withheld_seal` file module, which holds `Withheld`'s single
//!    constructor choke point (`CheckCtx::issue_withheld`) behind `rustc` field privacy.
//! 2. Decoded literal signatures (byte strings, byte/integer arrays, integer constants decoded to
//!    actual byte values while ignoring ordinary `LitStr` string literals by construction) plus
//!    exact `zip` crate identifiers across `src/` and `tests/`, checked against a token-precise
//!    reviewed exception table for test/oracle fixtures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

#[test]
fn observation_contracts_are_current_and_reject_undeclared_consumption() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("observations/generate.py");
    let mut result = std::process::Command::new("python3").arg(&script).args(["--check", "--self-test"]).output();
    if result.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        result = std::process::Command::new("python").arg(&script).args(["--check", "--self-test"]).output();
    }
    let output = result.expect("Python 3 is required for the observation-contract and model tooling gates");
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

#[test]
fn authority_boundary_seals_raw_zip_entries_and_capability_constructors() {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Err(err) = audit_crate_boundary(crate_root) {
        panic!("{err}");
    }
}

fn audit_crate_boundary(crate_root: &Path) -> Result<(), String> {
    let src_root = crate_root.join("src");
    let tests_root = crate_root.join("tests");

    let mut src_files = Vec::new();
    collect_rs_files(&src_root, &mut src_files);
    src_files.sort();

    let mut test_files = Vec::new();
    collect_rs_files(&tests_root, &mut test_files);
    test_files.sort();

    // Reviewed token-precise exception table for test/oracle files outside `package::authority`.
    // Every entry names the EXACT `zip` crate identifiers and decoded raw-header signature tokens
    // permitted in that file:
    //   - any detected token absent from a file's permitted set FAILS the test;
    //   - any permitted token no longer present in the file FAILS as stale (unrelated identifiers
    //     such as `raw_zip::` never satisfy `zip::` or writer identifiers, and ordinary `LitStr`
    //     string literals are ignored by construction).
    // For `src/` files this exception applies strictly to `#[cfg(test)]` / `*_tests.rs`; production
    // `src/` code has ZERO exceptions.
    let reviewed_exceptions: BTreeMap<&str, &[&str]> = BTreeMap::from([
        // #[cfg(test)] synthetic .docx fixture builders (`ZipWriter`) + local/central uncompressed-size patching
        ("src/lib.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod", "raw-lfh-bstr", "raw-cdfh-bstr"][..]),
        // synthetic .docx fixture builder (`ZipWriter`)
        ("src/resolution_tests.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod"][..]),
        // independent `zip` filename-decoding oracle included in `authority::tests`
        ("src/zip_name_tests.rs", &["zip::", "ZipArchive"][..]),
        // shared integration-test fixture builder (`ZipWriter`) + case/duplicate raw-header patching
        ("tests/common/mod.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod", "raw-lfh-bytes", "raw-cdfh-bytes"][..]),
        // synthetic stored-ZIP fixture builder
        ("tests/common/raw_zip.rs", &["raw-lfh-hex", "raw-cdfh-hex", "raw-eocd-hex"][..]),
        // synthetic deflated-payload fixture builder (`ZipWriter`) + byte-string local/central header patching
        (
            "tests/it/round20.rs",
            &["zip::", "ZipWriter", "FileOptions", "ExtendedFileOptions", "CompressionMethod", "raw-lfh-bstr", "raw-cdfh-bstr"][..],
        ),
        // synthetic encrypted-flag local/central header patching
        ("tests/it/round20_recording.rs", &["raw-lfh-bstr", "raw-cdfh-bstr"][..]),
        // synthetic raw-ZIP EOCD/CD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round21.rs",
            &["zip::", "ZipArchive", "raw-lfh-hex", "raw-cdfh-hex", "raw-eocd-hex", "raw-zip64-eocd-hex", "raw-zip64-loc-hex"][..],
        ),
        // synthetic malformed/EOCD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round22.rs",
            &[
                "zip::",
                "ZipArchive",
                "ZipWriter",
                "SimpleFileOptions",
                "CompressionMethod",
                "raw-lfh-bytes",
                "raw-lfh-hex",
                "raw-cdfh-hex",
                "raw-eocd-hex",
                "raw-zip64-eocd-hex",
                "raw-zip64-loc-hex",
            ][..],
        ),
        // synthetic malformed/EOCD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round23.rs",
            &[
                "zip::",
                "ZipArchive",
                "ZipWriter",
                "SimpleFileOptions",
                "CompressionMethod",
                "raw-lfh-bytes",
                "raw-lfh-hex",
                "raw-cdfh-hex",
                "raw-eocd-hex",
                "raw-zip64-eocd-hex",
                "raw-zip64-loc-hex",
            ][..],
        ),
    ]);

    let mut visited_exception_files: BTreeSet<String> = BTreeSet::new();
    let mut saw_authority = false;
    let mut saw_seal = false;
    let mut package_files: BTreeSet<String> = BTreeSet::new();

    for path in src_files.iter().chain(test_files.iter()) {
        let rel = path.strip_prefix(crate_root).unwrap().to_string_lossy().replace('\\', "/");
        if rel.starts_with("src/package/") {
            package_files.insert(rel.clone());
        }
        if rel == "src/contracts_generated.rs" {
            continue;
        }
        let raw = fs::read_to_string(path).unwrap();
        let all_tokens = parse_tokens(&raw, &rel);

        if rel == "src/package/authority.rs" {
            saw_authority = true;
            let prod_tokens = strip_cfg_test_items(&all_tokens);
            check_authority_pub_surface(&prod_tokens)?;
            check_authority_seal_link(&all_tokens)?;
            continue;
        }

        if rel == "src/package/authority/withheld_seal.rs" {
            saw_seal = true;
            check_withheld_seal(&all_tokens)?;
            continue;
        }

        // 1. Production code in `src/` (excluding `*_tests.rs` and `#[cfg(test)]` items):
        //    zero exceptions for any raw ZIP, authority-internal, or capability token.
        if rel.starts_with("src/") && !rel.ends_with("_tests.rs") {
            let prod_tokens = strip_cfg_test_items(&all_tokens);
            let prod_audit = audit_tokens(&prod_tokens);
            if !prod_audit.forbidden_authority.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden tokens {:?} found outside package::authority",
                    prod_audit.forbidden_authority
                ));
            }
            if !prod_audit.forbidden_struct_literals.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden struct literals {:?} found outside package::authority",
                    prod_audit.forbidden_struct_literals
                ));
            }
            if !prod_audit.zip_and_raw.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden ZIP/raw-header tokens {:?} found outside package::authority",
                    prod_audit.zip_and_raw
                ));
            }
        }

        // 2. Full file (including `#[cfg(test)]`, `*_tests.rs`, and `tests/**`):
        //    - Authority-internal and capability tokens have ZERO exceptions.
        let full_audit = audit_tokens(&all_tokens);
        if !full_audit.forbidden_authority.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: forbidden tokens {:?} found outside package::authority",
                full_audit.forbidden_authority
            ));
        }
        if !full_audit.forbidden_struct_literals.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: forbidden struct literals {:?} found outside package::authority",
                full_audit.forbidden_struct_literals
            ));
        }

        //    - ZIP reader/writer identifiers and decoded raw-header signatures require an exact
        //      token-precise entry in `reviewed_exceptions`.
        let permitted_tokens: BTreeSet<&str> = reviewed_exceptions.get(rel.as_str()).map(|list| list.iter().copied().collect()).unwrap_or_default();
        if reviewed_exceptions.contains_key(rel.as_str()) {
            visited_exception_files.insert(rel.clone());
        }
        let unpermitted: Vec<&str> = full_audit.zip_and_raw.difference(&permitted_tokens).copied().collect();
        if !unpermitted.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: unpermitted ZIP/raw-header tokens {unpermitted:?} outside reviewed exception list"
            ));
        }
        let stale: Vec<&str> = permitted_tokens.difference(&full_audit.zip_and_raw).copied().collect();
        if !stale.is_empty() {
            return Err(format!("stale exception tokens in reviewed_exceptions for {rel}: {stale:?} are no longer present in the file"));
        }
    }

    if !saw_authority {
        return Err("expected src/package/authority.rs to exist".to_string());
    }
    if !saw_seal {
        return Err("expected src/package/authority/withheld_seal.rs to exist (Withheld seal file is missing)".to_string());
    }
    let expected_package_files: BTreeSet<String> =
        ["src/package/authority.rs", "src/package/authority/withheld_seal.rs"].iter().map(|rel| rel.to_string()).collect();
    if package_files != expected_package_files {
        return Err(format!(
            "src/package/ must contain exactly authority.rs and authority/withheld_seal.rs (the Withheld seal file set), found {package_files:?}"
        ));
    }
    for exc in reviewed_exceptions.keys() {
        if !visited_exception_files.contains(*exc) {
            return Err(format!("stale file entry in reviewed_exceptions: {exc}"));
        }
    }
    Ok(())
}

#[test]
fn token_precise_boundary_scanner_rejects_raw_zip_import_as_zip_crate_match() {
    // Astra's Round-1 mutation probe: removing real ZIP/writer identifiers while leaving
    // `use raw_zip::Record;` must NOT satisfy `zip::` or writer tokens.
    let mutated = r#"
        #[path = "../common/raw_zip.rs"]
        mod raw_zip;
        use raw_zip::Record;
        fn helper(_r: &[Record]) {}
    "#;
    let audit = audit_tokens(&parse_tokens(mutated, "probe"));
    assert!(audit.zip_and_raw.is_empty(), "raw_zip:: import must never satisfy zip:: or writer tokens, got {:?}", audit.zip_and_raw);
}

#[test]
fn lexical_boundary_scanner_decodes_escaped_byte_strings_and_ignores_ordinary_strings() {
    // Astra's Round-2 escaping mutation 1: alternative escape spellings of ZIP signatures in
    // byte-string literals (`b"\x50\x4b\x03\x04"`, `b"\x50K\x01\x02"`), byte-char array literals
    // (`[b'P', b'K', 5, 6]`), and decimal u32 literals (`67324752u32` == 0x04034b50) are decoded to
    // actual byte/integer values and caught by construction.
    let escaped_signatures = r#"
        const A: &[u8] = b"\x50\x4b\x03\x04";
        const B: &[u8] = b"\x50K\x01\x02";
        const C: [u8; 4] = [b'P', b'K', 5, 6];
        const D: u32 = 67324752u32;
    "#;
    let escaped_audit = audit_tokens(&parse_tokens(escaped_signatures, "escaped"));
    assert_eq!(
        escaped_audit.zip_and_raw,
        BTreeSet::from(["raw-lfh-bstr", "raw-cdfh-bstr", "raw-eocd-bytes", "raw-lfh-hex"]),
        "escaped/alternative signature spellings must be decoded and detected by construction"
    );

    // Astra's Round-2 escaping mutation 2: tokens and byte-string spellings appearing inside
    // ordinary `LitStr` string literals (and raw strings) are ignored by construction.
    let inside_ordinary_strings = r####"
        const S1: &str = "b\"\x50\x4b\x03\x04\"";
        const S2: &str = r#"b"PK\x03\x04" [0x50, 0x4b, 0x03, 0x04] 0x04034b50"#;
        const S3: &str = "zip::ZipWriter CentralDirectory Withheld( SealedPackage {";
    "####;
    let string_audit = audit_tokens(&parse_tokens(inside_ordinary_strings, "strings"));
    assert!(
        string_audit.zip_and_raw.is_empty() && string_audit.forbidden_authority.is_empty() && string_audit.forbidden_struct_literals.is_empty(),
        "ordinary LitStr contents must be ignored by construction: zip={:?} auth={:?} struct={:?}",
        string_audit.zip_and_raw,
        string_audit.forbidden_authority,
        string_audit.forbidden_struct_literals
    );
}

#[test]
fn raw_identifier_mutations_are_flagged_by_boundary_and_visibility_audits() {
    // Direct scanner check: raw identifier spellings (`r#...`) must normalize to their plain
    // identifiers for ZIP access, authority-internal names, calls, and struct literals.
    let raw_zip_src = r#"
        use r#zip::r#ZipArchive as ReviewZipArchive;
        fn probe(_a: r#CentralDirectory) {
            let _ = r#part_bytes();
            let _ = r#SealedPackage { x: 1 };
        }
    "#;
    let raw_audit = audit_tokens(&parse_tokens(raw_zip_src, "raw_ident_probe"));
    assert_eq!(raw_audit.zip_and_raw, BTreeSet::from(["zip::", "ZipArchive"]));
    assert_eq!(raw_audit.forbidden_authority, BTreeSet::from(["CentralDirectory", "part_bytes("]));
    assert_eq!(raw_audit.forbidden_struct_literals, BTreeSet::from(["SealedPackage"]));

    // Full temporary-copy audit covering Astra's raw-identifier mutation in an unlisted test file
    // and raw spellings of private authority identifiers in the visibility audit.
    let tmp = TempCrateCopy::from_current_crate();
    audit_crate_boundary(&tmp.root).expect("unmodified temporary copy must pass full audit");

    // Mutation 1: unlisted test file with `use r#zip::r#ZipArchive as ReviewZipArchive;`.
    let unlisted_test = tmp.root.join("tests/it/raw_ident_mutation_probe.rs");
    fs::write(&unlisted_test, "use r#zip::r#ZipArchive as ReviewZipArchive;\n").unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("raw-identifier ZIP import in unlisted test file must fail audit");
    assert!(
        err.contains("tests/it/raw_ident_mutation_probe.rs") && err.contains("zip::") && err.contains("ZipArchive"),
        "expected audit error to flag raw ZIP import, got: {err}"
    );
    fs::remove_file(&unlisted_test).unwrap();

    // Mutation 2: raw private authority type, function, and Withheld constructor in `authority.rs`.
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig_authority = fs::read_to_string(&authority_path).unwrap();

    let pub_raw_type = format!("{orig_authority}\npub struct r#SealedEntry;\n");
    fs::write(&authority_path, &pub_raw_type).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub struct r#SealedEntry must fail visibility audit");
    assert!(err.contains("SealedEntry"), "expected visibility error for SealedEntry, got: {err}");

    let pub_raw_fn = format!("{orig_authority}\npub(crate) fn r#part_bytes() {{}}\n");
    fs::write(&authority_path, &pub_raw_fn).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub(crate) fn r#part_bytes must fail visibility audit");
    assert!(err.contains("part_bytes"), "expected visibility error for part_bytes, got: {err}");

    let raw_withheld_ctor = format!("{orig_authority}\nfn extra_withheld() {{ let _ = r#Withheld(()); }}\n");
    fs::write(&authority_path, &raw_withheld_ctor).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("extra r#Withheld(...) constructor must fail authority surface audit");
    assert!(err.contains("Withheld"), "expected Withheld constructor count error, got: {err}");

    // Positive control: raw-spelled `r#SealedPackage` with all-private fields must be recognized
    // and accepted without error.
    let raw_sealed_private_fields = orig_authority.replacen("pub struct SealedPackage {", "pub struct r#SealedPackage {", 1);
    assert_ne!(raw_sealed_private_fields, orig_authority, "expected SealedPackage definition in authority.rs");
    fs::write(&authority_path, &raw_sealed_private_fields).unwrap();
    audit_crate_boundary(&tmp.root).expect("raw-spelled r#SealedPackage with only private fields must pass authority surface audit");

    // Negative case: raw-spelled `r#SealedPackage` with a `pub` field must fail with the specific
    // field-visibility error (not a missing-definition lookup error).
    let raw_sealed_pub_field = orig_authority.replacen("pub struct SealedPackage {", "pub struct r#SealedPackage {\n    pub leak: u8,", 1);
    assert_ne!(raw_sealed_pub_field, orig_authority, "expected SealedPackage definition in authority.rs");
    fs::write(&authority_path, &raw_sealed_pub_field).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub field on r#SealedPackage must fail authority surface audit");
    assert_eq!(
        err, "SealedPackage must not expose any pub or pub(...) fields",
        "expected specific SealedPackage pub-field visibility error, got: {err}"
    );

    fs::write(&authority_path, &orig_authority).unwrap();
    audit_crate_boundary(&tmp.root).expect("restored temporary copy must pass full audit");
}

#[test]
fn aliased_zip_crate_imports_are_flagged_while_std_iter_zip_passes() {
    for src in [
        "use zip as zip_dep;",
        "use ::zip as zip_dep;",
        "use r#zip as zip_dep;",
        "extern crate zip as z;",
        "extern crate r#zip as z;",
        "use {std::fmt, zip as z};",
        "use ::{std::fmt, zip as z};",
        "use {{zip as z}};",
        "use {{{zip}}};",
        "use {{{zip as z}}};",
        "use ::{{zip as z}};",
        "use {std::fmt, {zip as z}};",
        "use {std::fmt, {{r#zip as z}}};",
    ] {
        let audit = audit_tokens(&parse_tokens(src, "zip_alias_probe"));
        assert!(audit.zip_and_raw.contains("zip::"), "expected ZIP crate reference for `{src}`, got {:?}", audit.zip_and_raw);
    }

    let std_controls = r#"
        use std::iter::zip as z;
        use ::std::iter::zip as z2;
        use std::iter::{zip as z3};
        use std::{iter::zip, fmt};
        use {std::{iter::zip, fmt}};
        use {{crate::local::zip}};
        use {{{crate::local::zip as z4}}};
        use {std::fmt, {crate::local::zip}};
    "#;
    let control_audit = audit_tokens(&parse_tokens(std_controls, "std_iter_zip_control"));
    assert!(
        control_audit.zip_and_raw.is_empty(),
        "qualified non-crate zip imports must not be flagged as ZIP crate references, got {:?}",
        control_audit.zip_and_raw
    );

    let tmp = TempCrateCopy::from_current_crate();
    let probe = tmp.root.join("tests/it/zip_alias_mutation_probe.rs");

    for control in ["use std::iter::zip as z;\n", "use std::{iter::zip, fmt};\n", "use {{crate::local::zip}};\n"] {
        fs::write(&probe, control).unwrap();
        audit_crate_boundary(&tmp.root).unwrap_or_else(|e| panic!("control `{control}` must pass full crate boundary audit: {e}"));
    }

    for src in ["use zip as zip_dep;\n", "extern crate zip as z;\n", "use {{zip as z}};\n", "use {{{zip}}};\n", "use {std::fmt, {zip as z}};\n"] {
        fs::write(&probe, src).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("aliased zip crate import must fail full crate boundary audit");
        assert!(err.contains("tests/it/zip_alias_mutation_probe.rs") && err.contains("zip::"), "expected audit error to flag `{src}`, got: {err}");
    }

    fs::remove_file(&probe).unwrap();

    // Production file mutation (Astra Finding 2): `use {{zip as z}};` in `src/` must fail.
    let prod_probe = tmp.root.join("src/nested_zip_alias_probe.rs");
    fs::write(&prod_probe, "use {{zip as z}};\n").unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("nested root use group `use {{zip as z}};` in production src/ must fail");
    assert!(
        err.contains("src/nested_zip_alias_probe.rs") && err.contains("production") && err.contains("zip::"),
        "expected production audit error for nested root use group, got: {err}"
    );
    fs::remove_file(&prod_probe).unwrap();
}

#[test]
fn raw_use_module_identifier_is_not_mistaken_for_use_keyword() {
    // Astra Finding 3: `r#use` is an ordinary module identifier, never the `use` keyword.
    let clean_raw_use = r#"
        mod r#use {
            pub fn zip() {}
        }
        use crate::r#use::zip as z;
        use crate::r#use::{zip as z2};
        use crate::r#use::{{zip as z3}};
    "#;
    let audit = audit_tokens(&parse_tokens(clean_raw_use, "raw_use_mod_control"));
    assert!(
        audit.zip_and_raw.is_empty(),
        "raw identifier `r#use` before `::zip` must not be mistaken for the `use` keyword, got {:?}",
        audit.zip_and_raw
    );

    // Genuine root `zip` crate imports (including raw-identifier crate name `r#zip`) stay rejected.
    for src in ["use zip as z;", "use ::zip as z;", "use r#zip as z;", "use ::r#zip as z;", "extern crate zip as z;", "extern crate r#zip as z;"] {
        let audit = audit_tokens(&parse_tokens(src, "genuine_root_zip_probe"));
        assert!(audit.zip_and_raw.contains("zip::"), "expected ZIP crate reference for `{src}`, got {:?}", audit.zip_and_raw);
    }

    let tmp = TempCrateCopy::from_current_crate();
    let prod_probe = tmp.root.join("src/raw_use_mod_probe.rs");
    fs::write(&prod_probe, "mod r#use { pub fn zip() {} }\nuse crate::r#use::zip as z;\n").unwrap();
    audit_crate_boundary(&tmp.root).expect("`use crate::r#use::zip as z;` in production src/ must stay clean");
    fs::remove_file(&prod_probe).unwrap();
}

#[test]
fn withheld_seal_closed_shape_rejects_named_mutations() {
    let tmp = TempCrateCopy::from_current_crate();
    audit_crate_boundary(&tmp.root).expect("unmodified temporary copy must pass the Withheld seal audit");

    let authority_path = tmp.root.join("src/package/authority.rs");
    let seal_path = tmp.root.join("src/package/authority/withheld_seal.rs");
    let orig_authority = fs::read_to_string(&authority_path).unwrap();
    let orig_seal = fs::read_to_string(&seal_path).unwrap();

    // Positive control: the canonical seal fixture and valid non-compound spacing pass.
    fs::write(&seal_path, WITHHELD_SEAL_CANONICAL).unwrap();
    audit_crate_boundary(&tmp.root).expect("canonical Withheld seal fixture must pass the audit");
    let spaced_generics_seal = replace_once(WITHHELD_SEAL_CANONICAL, "Withheld<'scope>", "Withheld< 'scope >", "spaced generic positive control");
    let tight_or_not_seal = replace_once(&spaced_generics_seal, "!deduplicate || !self", "!deduplicate||!self", "tight ||! positive control");
    fs::write(&seal_path, &tight_or_not_seal).unwrap();
    audit_crate_boundary(&tmp.root).expect("valid non-compound punctuation spacing in the seal file must pass");
    fs::write(&seal_path, &orig_seal).unwrap();

    // Run all negative mutation cases against the checked-in source.
    assert_withheld_seal_mutations_fail(&tmp.root);

    // Positive control (Finding 4 & 5): raw-identifier spellings of ordinary identifiers in both
    // `withheld_seal.rs` and the `authority.rs` seal links must pass the audit, AND the negative
    // mutation suite must still apply and reject every case when the checked-in source uses them.
    let raw_seal = replace_once(
        &replace_once(
            &replace_once(
                &replace_once(WITHHELD_SEAL_CANONICAL, "pub struct Withheld<'scope>", "pub struct r#Withheld<'scope>", "raw Withheld decl"),
                "fn issue_withheld",
                "fn r#issue_withheld",
                "raw issue_withheld fn",
            ),
            "-> Withheld<'scope>",
            "-> r#Withheld<'scope>",
            "raw Withheld ret",
        ),
        "Withheld(self._brand)",
        "r#Withheld(self._brand)",
        "raw Withheld ctor",
    );
    let raw_authority_from = |src: &str| {
        replace_authority_use_link(
            &replace_authority_mod_link(src, "mod r#withheld_seal;", "raw mod link", true),
            "pub use r#withheld_seal::r#Withheld;",
            "raw use link",
            true,
        )
    };
    let raw_authority = raw_authority_from(&orig_authority);
    fs::write(&seal_path, &raw_seal).unwrap();
    fs::write(&authority_path, &raw_authority).unwrap();
    audit_crate_boundary(&tmp.root).expect("raw-identifier spellings of ordinary seal identifiers must pass the Withheld seal audit");

    // Reapplying the positive-control setup to already-raw links must be idempotent.
    let reapplied_raw_authority = raw_authority_from(&raw_authority);
    assert_eq!(reapplied_raw_authority, raw_authority, "raw seal-link positive controls must be idempotent");
    fs::write(&authority_path, &reapplied_raw_authority).unwrap();
    audit_crate_boundary(&tmp.root).expect("reapplying raw seal-link positive controls must still pass the Withheld seal audit");
    assert_withheld_seal_mutations_fail(&tmp.root);

    fs::write(&seal_path, &orig_seal).unwrap();
    fs::write(&authority_path, &orig_authority).unwrap();
    audit_crate_boundary(&tmp.root).expect("restored temporary copy must pass the Withheld seal audit");
}

fn replace_once(base: &str, needle: &str, replacement: &str, label: &str) -> String {
    assert!(base.contains(needle), "mutation `{label}` target `{needle}` not found in fixture");
    let mutated = base.replacen(needle, replacement, 1);
    assert_ne!(mutated, base, "mutation `{label}` must change its input");
    mutated
}

fn replace_authority_mod_link(src: &str, replacement: &str, label: &str, allow_already_applied: bool) -> String {
    let tokens = parse_tokens(src, "authority.rs");
    let rep_tokens = parse_tokens(replacement, label);
    let mut out = Vec::with_capacity(tokens.len() + rep_tokens.len());
    let mut matches = 0usize;
    let mut already_applied = false;
    let mut i = 0;
    while i < tokens.len() {
        if is_keyword(&tokens, i, "mod")
            && is_ident(&tokens, i + 1, "withheld_seal")
            && matches!(tokens.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == ';')
        {
            matches += 1;
            already_applied = tokens[i..i + 3].iter().cloned().collect::<TokenStream>().to_string()
                == rep_tokens.iter().cloned().collect::<TokenStream>().to_string();
            out.extend(rep_tokens.iter().cloned());
            i += 3;
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    assert_eq!(matches, 1, "mutation `{label}` must match exactly one `mod withheld_seal;` link in authority.rs");
    let mutated = out.into_iter().collect::<TokenStream>().to_string();
    if !(allow_already_applied && already_applied) {
        assert_ne!(mutated, src, "mutation `{label}` must change authority.rs");
    }
    mutated
}

fn replace_authority_use_link(src: &str, replacement: &str, label: &str, allow_already_applied: bool) -> String {
    let tokens = parse_tokens(src, "authority.rs");
    let rep_tokens = parse_tokens(replacement, label);
    let mut out = Vec::with_capacity(tokens.len() + rep_tokens.len());
    let mut matches = 0usize;
    let mut already_applied = false;
    let mut i = 0;
    while i < tokens.len() {
        if is_keyword(&tokens, i, "pub")
            && is_keyword(&tokens, i + 1, "use")
            && is_ident(&tokens, i + 2, "withheld_seal")
            && is_path_colon_colon(&tokens, i + 3)
            && is_ident(&tokens, i + 5, "Withheld")
            && matches!(tokens.get(i + 6), Some(TokenTree::Punct(p)) if p.as_char() == ';')
        {
            matches += 1;
            already_applied = tokens[i..i + 7].iter().cloned().collect::<TokenStream>().to_string()
                == rep_tokens.iter().cloned().collect::<TokenStream>().to_string();
            out.extend(rep_tokens.iter().cloned());
            i += 7;
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    assert_eq!(matches, 1, "mutation `{label}` must match exactly one `pub use withheld_seal::Withheld;` link in authority.rs");
    let mutated = out.into_iter().collect::<TokenStream>().to_string();
    if !(allow_already_applied && already_applied) {
        assert_ne!(mutated, src, "mutation `{label}` must change authority.rs");
    }
    mutated
}

fn build_seal_mutations() -> Vec<(&'static str, String)> {
    let base = WITHHELD_SEAL_CANONICAL;
    vec![
        // m1: visibility on the tuple field (plain and spaced-parenthesized spellings).
        ("m1a pub tuple field", replace_once(base, "(InvariantBrand<'scope>);", "(pub InvariantBrand<'scope>);", "m1a")),
        ("m1b pub(super) tuple field", replace_once(base, "(InvariantBrand<'scope>);", "(pub ( super ) InvariantBrand<'scope>);", "m1b")),
        // m2: wrong field type.
        ("m2a PhantomData field", replace_once(base, "(InvariantBrand<'scope>);", "(PhantomData<InvariantBrand<'scope>>);", "m2a")),
        ("m2b unit field", replace_once(base, "(InvariantBrand<'scope>);", "();", "m2b")),
        // m6: nested module / macro_rules! inside the seal file.
        ("m6a nested mod", format!("{base}\nmod nested {{}}\n")),
        ("m6b macro_rules", format!("{base}\nmacro_rules! forge {{ () => {{}}; }}\n")),
        // m7: extra fn / impl inside the seal file.
        ("m7a extra fn", format!("{base}\nfn silent_withheld() {{}}\n")),
        ("m7b extra impl", format!("{base}\nimpl<'scope> Withheld<'scope> {{}}\n")),
        // m8: visibility, signature, or accounting tampering on `issue_withheld`.
        ("m8a pub issue_withheld", replace_once(base, "pub(super) fn issue_withheld", "pub fn issue_withheld", "m8a")),
        ("m8b signature change", replace_once(base, "message: String", "message: &str", "m8b")),
        ("m8c set_incomplete removed", replace_once(base, "        self.acc.set_incomplete();\n", "", "m8c")),
        ("m8d note call removed", replace_once(base, "self.acc.note(message);", "self.acc.set_incomplete();", "m8d")),
        // m9: unauthorized attributes inside the seal file (including non-comment `doc` forms).
        ("m9a allow attribute", replace_once(base, "#[must_use]", "#[allow(dead_code)]\n#[must_use]", "m9a")),
        ("m9b cfg attribute", replace_once(base, "#[must_use]", "#[cfg(any())]\n#[must_use]", "m9b")),
        ("m9d doc(hidden) above child struct", replace_once(base, "#[must_use]", "#[doc(hidden)]\n#[must_use]", "m9d")),
        ("m9f doc = stringify!(Self) above child must_use", replace_once(base, "#[must_use]", "#[doc = stringify!(Self)]\n#[must_use]", "m9f")),
        // m10: use rename / glob / extra use.
        (
            "m10a renamed import",
            replace_once(base, "use super::{CheckCtx, InvariantBrand};", "use super::{Forger as CheckCtx, InvariantBrand};", "m10a"),
        ),
        ("m10b glob import", replace_once(base, "use super::{CheckCtx, InvariantBrand};", "use super::*;", "m10b")),
        (
            "m10c extra use",
            replace_once(
                base,
                "use super::{CheckCtx, InvariantBrand};\n",
                "use super::{CheckCtx, InvariantBrand};\nuse super::SealedPackage;\n",
                "m10c",
            ),
        ),
        // m11: alternative constructor spellings inside `issue_withheld`.
        ("m11a turbofish ctor", replace_once(base, "        Withheld(self._brand)\n", "        Withheld::<'scope>(self._brand)\n", "m11a")),
        ("m11b parenthesized ctor", replace_once(base, "        Withheld(self._brand)\n", "        (Withheld)(self._brand)\n", "m11b")),
        (
            "m11c value-path ctor",
            replace_once(base, "        Withheld(self._brand)\n", "        let f = Withheld;\n        f(self._brand)\n", "m11c"),
        ),
        (
            "m11d struct-literal return",
            replace_once(base, "        Withheld(self._brand)\n", "        return Withheld::<'scope> { 0: self._brand };\n", "m11d"),
        ),
        // m13: ZIP-quarantine violations inside the seal file.
        ("m13a raw signature", format!("{base}\nconst SIG: &[u8] = b\"PK\\x03\\x04\";\n")),
        ("m13b forbidden ident", format!("{base}\nfn z(_e: SealedEntry) {{}}\n")),
        ("m13c zip import", format!("{base}\nuse zip::ZipArchive;\n")),
        // Lexical fidelity (Finding 5): raw keyword spelling and split compound operator.
        ("f5a raw keyword r#if", replace_once(base, "if !deduplicate", "r#if !deduplicate", "f5a")),
        ("f5b split || operator", replace_once(base, "||", "| |", "f5b")),
    ]
}

fn build_authority_mutations(orig_authority: &str) -> Vec<(&'static str, String)> {
    vec![
        // m3: extra `Withheld` type declarations, including balanced and unbalanced `<` traps.
        ("m3a struct decl", format!("{orig_authority}\nstruct Withheld;\n")),
        ("m3b decl after truncation trap", format!("{orig_authority}\n#[cfg(test)] const TRUNC: bool = 1 < 2;\nstruct Withheld;\n")),
        ("m3c type alias decl", format!("{orig_authority}\ntype Withheld = ();\n")),
        (
            "m3d decl after balanced comparison trap",
            format!("{orig_authority}\n#[cfg(test)] const _: bool = 1 < 2;\nstruct Withheld;\nconst _: bool = 2 > 1;\n"),
        ),
        // m4: non-private or inline seal module link.
        ("m4a pub mod", replace_authority_mod_link(orig_authority, "pub mod withheld_seal;", "m4a", false)),
        ("m4b pub(crate) mod", replace_authority_mod_link(orig_authority, "pub(crate) mod withheld_seal;", "m4b", false)),
        ("m4c inline mod", replace_authority_mod_link(orig_authority, "mod withheld_seal {}", "m4c", false)),
        // m5: seal detachment (re-export removed, narrowed, or cfg-disabled).
        ("m5a re-export removed", replace_authority_use_link(orig_authority, "", "m5a", false)),
        ("m5b re-export narrowed", replace_authority_use_link(orig_authority, "pub(crate) use withheld_seal::Withheld;", "m5b", false)),
        (
            "m5c cfg-disabled re-export paired with pub(crate)",
            replace_authority_use_link(
                orig_authority,
                "#[cfg(any())]\npub use withheld_seal::Withheld;\npub(crate) use withheld_seal::Withheld;",
                "m5c",
                false,
            ),
        ),
        ("m5d cfg(test) re-export", replace_authority_use_link(orig_authority, "#[cfg(test)]\npub use withheld_seal::Withheld;", "m5d", false)),
        // m9: unauthorized attributes on the seal module link or re-export.
        ("m9c attr on mod link", replace_authority_mod_link(orig_authority, "#[allow(dead_code)]\nmod withheld_seal;", "m9c", false)),
        ("m9e doc(hidden) on mod link", replace_authority_mod_link(orig_authority, "#[doc(hidden)]\nmod withheld_seal;", "m9e", false)),
        (
            "m9g doc(hidden) on re-export",
            replace_authority_use_link(orig_authority, "#[doc(hidden)]\npub use withheld_seal::Withheld;", "m9g", false),
        ),
        // m12 (authority half): extra module declarations, including hidden behind `<` traps and
        // non-exempt `#[cfg(test)]` modules.
        ("m12a second mod decl", format!("{orig_authority}\nmod other;\n")),
        (
            "m12c mod decl after balanced comparison trap",
            format!("{orig_authority}\n#[cfg(test)] const _: bool = 1 < 2;\nmod other {{}}\nconst _: bool = 2 > 1;\n"),
        ),
        ("m12d mod decl after unbalanced comparison trap", format!("{orig_authority}\n#[cfg(test)] const _: bool = 1 < 2;\nmod other;\n")),
        ("m12e cfg(test) non-exempt mod", format!("{orig_authority}\n#[cfg(test)]\nmod other {{}}\n")),
        // Lexical fidelity (Finding 5): split `::` in parent re-export path.
        ("f5c split path :: in re-export", replace_authority_use_link(orig_authority, "pub use withheld_seal: :Withheld;", "f5c", false)),
    ]
}

fn assert_withheld_seal_mutations_fail(tmp_root: &Path) {
    let authority_path = tmp_root.join("src/package/authority.rs");
    let seal_path = tmp_root.join("src/package/authority/withheld_seal.rs");
    let orig_authority = fs::read_to_string(&authority_path).unwrap();
    let orig_seal = fs::read_to_string(&seal_path).unwrap();

    for (label, mutated) in build_seal_mutations() {
        assert_ne!(mutated, WITHHELD_SEAL_CANONICAL, "mutation {label} must change the canonical seal fixture");
        fs::write(&seal_path, &mutated).unwrap();
        let err = audit_crate_boundary(tmp_root).expect_err(&format!("mutation {label} must fail the Withheld seal audit"));
        assert!(err.contains("Withheld") || err.contains("withheld_seal"), "mutation {label}: error must name the seal, got: {err}");
        fs::write(&seal_path, &orig_seal).unwrap();
    }

    for (label, mutated) in build_authority_mutations(&orig_authority) {
        assert_ne!(mutated, orig_authority, "mutation {label} must change authority.rs");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(tmp_root).expect_err(&format!("mutation {label} must fail the Withheld seal audit"));
        assert!(err.contains("Withheld") || err.contains("withheld_seal"), "mutation {label}: error must name the seal, got: {err}");
        fs::write(&authority_path, &orig_authority).unwrap();
    }

    // m12 (file half): an extra file under `src/package/`.
    let other_path = tmp_root.join("src/package/other.rs");
    fs::write(&other_path, "pub fn other() {}\n").unwrap();
    let err = audit_crate_boundary(tmp_root).expect_err("mutation m12b extra package file must fail the Withheld seal audit");
    assert!(err.contains("Withheld") || err.contains("withheld_seal"), "mutation m12b: error must name the seal, got: {err}");
    fs::remove_file(&other_path).unwrap();

    // m14: the seal file is missing.
    fs::remove_file(&seal_path).unwrap();
    let err = audit_crate_boundary(tmp_root).expect_err("mutation m14 missing seal file must fail the Withheld seal audit");
    assert!(err.contains("Withheld") || err.contains("withheld_seal"), "mutation m14: error must name the seal, got: {err}");
    fs::write(&seal_path, &orig_seal).unwrap();
}

#[test]
fn modifier_prefixed_authority_functions_are_rejected_by_visibility_audit() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();

    for decl in [
        "pub(crate) const fn part_bytes() {}",
        "pub(crate) async fn part_bytes() {}",
        "pub(crate) unsafe fn part_bytes() {}",
        "pub(crate) extern \"C\" fn part_bytes() {}",
        "pub(crate) extern fn part_bytes() {}",
        "pub(crate) const unsafe extern \"C\" fn r#part_bytes() {}",
    ] {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("modifier-prefixed forbidden fn must fail visibility audit");
        assert!(err.contains("fn part_bytes must remain private"), "expected part_bytes visibility error for `{decl}`, got: {err}");
    }

    let const_control = format!("{orig}\npub(crate) const PART_BYTES_CONTROL: usize = 0;\n");
    fs::write(&authority_path, &const_control).unwrap();
    audit_crate_boundary(&tmp.root).expect("pub(crate) const item must not trigger fn visibility check");

    fs::write(&authority_path, &orig).unwrap();
}

struct TempCrateCopy {
    root: PathBuf,
}

impl TempCrateCopy {
    fn from_current_crate() -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("wordcraft-validate-audit-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for sub in ["src", "tests"] {
            let mut files = Vec::new();
            collect_rs_files(&crate_root.join(sub), &mut files);
            for src_path in files {
                let rel = src_path.strip_prefix(crate_root).unwrap();
                let dst_path = root.join(rel);
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::copy(&src_path, &dst_path).unwrap();
            }
        }
        Self { root }
    }
}

impl Drop for TempCrateCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct TokenAudit {
    forbidden_authority: BTreeSet<&'static str>,
    forbidden_struct_literals: BTreeSet<&'static str>,
    zip_and_raw: BTreeSet<&'static str>,
}

struct ZipSignature {
    bytes: [u8; 4],
    le_u32: u32,
    hex_label: &'static str,
    bytes_label: &'static str,
    bstr_label: &'static str,
}

fn zip_signatures() -> [ZipSignature; 5] {
    // Construct signature bytes from scalar byte tuples rather than 4-byte array or hex u32
    // literals so this test file never triggers its own raw-header signature audit.
    let mk = |(a, b, c, d): (u8, u8, u8, u8), hex_label, bytes_label, bstr_label| {
        let bytes = [a, b, c, d];
        ZipSignature { bytes, le_u32: u32::from_le_bytes(bytes), hex_label, bytes_label, bstr_label }
    };
    [
        mk((b'P', b'K', 3, 4), "raw-lfh-hex", "raw-lfh-bytes", "raw-lfh-bstr"),
        mk((b'P', b'K', 1, 2), "raw-cdfh-hex", "raw-cdfh-bytes", "raw-cdfh-bstr"),
        mk((b'P', b'K', 5, 6), "raw-eocd-hex", "raw-eocd-bytes", "raw-eocd-bstr"),
        mk((b'P', b'K', 6, 6), "raw-zip64-eocd-hex", "raw-zip64-eocd-bytes", "raw-zip64-eocd-bstr"),
        mk((b'P', b'K', 6, 7), "raw-zip64-loc-hex", "raw-zip64-loc-bytes", "raw-zip64-loc-bstr"),
    ]
}

const FORBIDDEN_AUTHORITY_IDENTS: &[&str] = &[
    "CentralDirectory",
    "find_eocd",
    "reader_checked_directory",
    "SealedEntry",
    "RecordMeta",
    "RawDirectory",
    "RawDirectoryView",
    "UnconditionalArchiveFatalProof",
];

const FORBIDDEN_AUTHORITY_CALLS: &[(&str, &str)] = &[
    ("Withheld", "Withheld("),
    ("OpcScope", "OpcScope("),
    ("EntryScope", "EntryScope("),
    ("TransitionalScope", "TransitionalScope("),
    ("XmlPartRef", "XmlPartRef("),
    ("part_bytes", "part_bytes("),
    ("part_decoded", "part_decoded("),
    ("complete_records_sorted", "complete_records_sorted("),
    ("raw_directory_view", "raw_directory_view("),
];

const FORBIDDEN_STRUCT_LITERALS: &[&str] = &[
    "Withheld",
    "OpcScope",
    "EntryScope",
    "TransitionalScope",
    "OwnerScope",
    "PartRef",
    "XmlPartRef",
    "SelectedSupportingPart",
    "MediaMismatch",
    "ConsumedMedia",
    "RawZip",
    "SealedPackage",
];

const ZIP_CRATE_TYPES: &[&str] =
    &["ZipArchive", "ZipFile", "ZipWriter", "SimpleFileOptions", "FileOptions", "ExtendedFileOptions", "CompressionMethod"];

fn parse_tokens(src: &str, label: &str) -> Vec<TokenTree> {
    let stream: TokenStream = src.parse().unwrap_or_else(|e| panic!("failed to tokenize {label}: {e}"));
    stream.into_iter().collect()
}

fn audit_tokens(tokens: &[TokenTree]) -> TokenAudit {
    let sigs = zip_signatures();
    let mut out = TokenAudit::default();
    walk_tokens(tokens, &sigs, &mut out);
    out
}

fn normalize_ident_name(raw: &str) -> &str {
    raw.strip_prefix("r#").unwrap_or(raw)
}

fn ident_eq_normalized(ident: &proc_macro2::Ident, expected: &str) -> bool {
    let raw = ident.to_string();
    normalize_ident_name(&raw) == expected
}

fn walk_tokens(tokens: &[TokenTree], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    for (idx, tt) in tokens.iter().enumerate() {
        match tt {
            TokenTree::Ident(ident) => {
                let raw = ident.to_string();
                audit_ident(tokens, idx, normalize_ident_name(&raw), out);
            }
            TokenTree::Literal(lit) => audit_literal(&lit.to_string(), sigs, out),
            TokenTree::Group(group) => {
                let inner: Vec<TokenTree> = group.stream().into_iter().collect();
                if group.delimiter() == Delimiter::Bracket {
                    audit_byte_array_literals(&inner, sigs, out);
                } else if group.delimiter() == Delimiter::Brace && is_root_use_group(tokens, idx) {
                    audit_root_use_group(&inner, out);
                }
                walk_tokens(&inner, sigs, out);
            }
            TokenTree::Punct(_) => {}
        }
    }
}

fn audit_ident(tokens: &[TokenTree], idx: usize, name: &str, out: &mut TokenAudit) {
    let name = normalize_ident_name(name);
    if name == "zip" && (is_path_colon_colon(tokens, idx + 1) || is_zip_crate_root_import(tokens, idx)) {
        out.zip_and_raw.insert("zip::");
    }
    if let Some(&ty) = ZIP_CRATE_TYPES.iter().find(|&&candidate| candidate == name) {
        out.zip_and_raw.insert(ty);
    }
    if let Some(&forbidden) = FORBIDDEN_AUTHORITY_IDENTS.iter().find(|&&candidate| candidate == name) {
        out.forbidden_authority.insert(forbidden);
    }
    if matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
        && let Some(&(_, label)) = FORBIDDEN_AUTHORITY_CALLS.iter().find(|&&(candidate, _)| candidate == name)
    {
        out.forbidden_authority.insert(label);
    }
    if matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace)
        && !is_type_decl_or_return(tokens, idx)
        && let Some(&ty) = FORBIDDEN_STRUCT_LITERALS.iter().find(|&&candidate| candidate == name)
    {
        out.forbidden_struct_literals.insert(ty);
    }
}

fn is_ident(tokens: &[TokenTree], idx: usize, expected: &str) -> bool {
    matches!(tokens.get(idx), Some(TokenTree::Ident(id)) if ident_eq_normalized(id, expected))
}

fn is_keyword(tokens: &[TokenTree], idx: usize, kw: &str) -> bool {
    matches!(tokens.get(idx), Some(TokenTree::Ident(id)) if id == kw)
}

fn is_zip_crate_root_import(tokens: &[TokenTree], idx: usize) -> bool {
    (idx >= 1 && is_keyword(tokens, idx - 1, "use"))
        || (idx >= 3 && is_path_colon_colon(tokens, idx - 2) && is_keyword(tokens, idx - 3, "use"))
        || (idx >= 2 && is_keyword(tokens, idx - 2, "extern") && is_keyword(tokens, idx - 1, "crate"))
}

fn is_root_use_group(tokens: &[TokenTree], brace_idx: usize) -> bool {
    (brace_idx >= 1 && is_keyword(tokens, brace_idx - 1, "use"))
        || (brace_idx >= 3 && is_path_colon_colon(tokens, brace_idx - 2) && is_keyword(tokens, brace_idx - 3, "use"))
}

fn audit_root_use_group(inner: &[TokenTree], out: &mut TokenAudit) {
    let mut i = 0;
    let mut at_entry_start = true;
    while i < inner.len() {
        if at_entry_start {
            if is_path_colon_colon(inner, i) {
                i += 2;
            }
            if let Some(TokenTree::Group(group)) = inner.get(i)
                && group.delimiter() == Delimiter::Brace
            {
                let nested: Vec<TokenTree> = group.stream().into_iter().collect();
                audit_root_use_group(&nested, out);
            } else if is_ident(inner, i, "zip") {
                out.zip_and_raw.insert("zip::");
            }
            at_entry_start = false;
            i += 1;
            continue;
        }
        if matches!(&inner[i], TokenTree::Punct(p) if p.as_char() == ',') {
            at_entry_start = true;
        }
        i += 1;
    }
}

fn is_path_colon_colon(tokens: &[TokenTree], start: usize) -> bool {
    matches!(
        (tokens.get(start), tokens.get(start + 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)))
            if p1.as_char() == ':' && p1.spacing() == proc_macro2::Spacing::Joint && p2.as_char() == ':'
    )
}

fn is_type_decl_or_return(tokens: &[TokenTree], idx: usize) -> bool {
    if idx == 0 {
        return false;
    }
    match &tokens[idx - 1] {
        TokenTree::Ident(prev) => matches!(prev.to_string().as_str(), "struct" | "impl" | "trait" | "enum"),
        TokenTree::Punct(p) if p.as_char() == '>' && idx >= 2 => {
            matches!(&tokens[idx - 2], TokenTree::Punct(prev) if prev.as_char() == '-')
        }
        _ => false,
    }
}

fn audit_literal(raw_lit: &str, sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    let Ok(parsed) = litrs::Literal::parse(raw_lit) else { return };
    match parsed {
        // Ordinary text string literals (`"..."`, `r#"..."#`) are ignored by construction.
        litrs::Literal::String(_) => {}
        // Byte-string literals (`b"..."`, `br#"..."#`) are decoded to their actual byte values.
        litrs::Literal::ByteString(bs) => {
            let decoded = bs.value();
            for sig in sigs {
                if decoded.windows(4).any(|w| w == sig.bytes) {
                    out.zip_and_raw.insert(sig.bstr_label);
                }
            }
        }
        // Integer literals (hex, decimal, octal, binary, with underscores or type suffixes) are
        // decoded to their numeric u32 value.
        litrs::Literal::Integer(int_lit) => {
            if let Some(val) = int_lit.value::<u32>() {
                for sig in sigs {
                    if val == sig.le_u32 {
                        out.zip_and_raw.insert(sig.hex_label);
                    }
                }
            }
        }
        _ => {}
    }
}

fn audit_byte_array_literals(inner: &[TokenTree], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    // Decode comma-separated sequences of byte or integer-u8 literals inside `[...]` into actual
    // byte values (handling `[0x50, 0x4b, 0x03, 0x04]`, `[b'P', b'K', 3, 4]`, `[80u8, ...]`, etc.).
    let mut run: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        if let TokenTree::Literal(lit) = &inner[i]
            && let Some(byte) = decode_u8_literal(&lit.to_string())
        {
            run.push(byte);
            i += 1;
            if matches!(inner.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ',') {
                i += 1;
            }
            continue;
        }
        check_byte_run(&run, sigs, out);
        run.clear();
        i += 1;
    }
    check_byte_run(&run, sigs, out);
}

fn decode_u8_literal(raw_lit: &str) -> Option<u8> {
    match litrs::Literal::parse(raw_lit).ok()? {
        litrs::Literal::Byte(b) => Some(b.value()),
        litrs::Literal::Integer(i) => i.value::<u8>(),
        _ => None,
    }
}

fn check_byte_run(bytes: &[u8], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    if bytes.len() < 4 {
        return;
    }
    for sig in sigs {
        if bytes.windows(4).any(|w| w == sig.bytes) {
            out.zip_and_raw.insert(sig.bytes_label);
        }
    }
}

/// Remove `#[cfg(test)]` attributed items (including `mod tests { ... }` and test helper items)
/// from a tokenized module stream so production `src/` audits have zero test noise.
fn strip_cfg_test_items(tokens: &[TokenTree]) -> Vec<TokenTree> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let attr_start = i;
        let mut is_cfg_test = false;
        while is_outer_attr_at(tokens, i) {
            if let TokenTree::Group(g) = &tokens[i + 1]
                && group_is_cfg_test(g)
            {
                is_cfg_test = true;
            }
            i += 2;
        }
        if is_cfg_test {
            i = skip_single_item(tokens, i);
            continue;
        }
        if i > attr_start {
            out.extend_from_slice(&tokens[attr_start..i]);
            continue;
        }
        match &tokens[i] {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace && is_mod_body(tokens, i) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let stripped = strip_cfg_test_items(&inner);
                let rebuilt: TokenStream = stripped.into_iter().collect();
                out.push(TokenTree::Group(proc_macro2::Group::new(Delimiter::Brace, rebuilt)));
            }
            other => out.push(other.clone()),
        }
        i += 1;
    }
    out
}

fn is_outer_attr_at(tokens: &[TokenTree], i: usize) -> bool {
    matches!(
        (tokens.get(i), tokens.get(i + 1)),
        (Some(TokenTree::Punct(p)), Some(TokenTree::Group(g))) if p.as_char() == '#' && g.delimiter() == Delimiter::Bracket
    )
}

fn group_is_cfg_test(group: &proc_macro2::Group) -> bool {
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    if let [TokenTree::Ident(cfg), TokenTree::Group(args)] = inner.as_slice()
        && cfg == "cfg"
        && args.delimiter() == Delimiter::Parenthesis
    {
        let arg_tokens: Vec<TokenTree> = args.stream().into_iter().collect();
        return matches!(arg_tokens.as_slice(), [TokenTree::Ident(id)] if id == "test");
    }
    false
}

fn is_arrow_gt(tokens: &[TokenTree], idx: usize) -> bool {
    idx > 0
        && matches!(
            &tokens[idx - 1],
            TokenTree::Punct(prev) if prev.spacing() == proc_macro2::Spacing::Joint && matches!(prev.as_char(), '-' | '=')
        )
}

fn find_item_end(tokens: &[TokenTree], mut i: usize) -> Option<(usize, Option<&proc_macro2::Group>)> {
    let mut angle_depth = 0usize;
    while i < tokens.len() {
        match &tokens[i] {
            TokenTree::Punct(p) if p.as_char() == '<' => angle_depth += 1,
            TokenTree::Punct(p) if p.as_char() == '>' && !is_arrow_gt(tokens, i) => {
                angle_depth = angle_depth.saturating_sub(1);
            }
            TokenTree::Punct(p) if p.as_char() == ';' && angle_depth == 0 => return Some((i + 1, None)),
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace && angle_depth == 0 => return Some((i + 1, Some(g))),
            _ => {}
        }
        i += 1;
    }
    None
}

fn skip_single_item(tokens: &[TokenTree], start: usize) -> usize {
    find_item_end(tokens, start).map_or(tokens.len(), |(next, _)| next)
}

fn is_mod_body(tokens: &[TokenTree], brace_idx: usize) -> bool {
    brace_idx >= 2 && matches!(&tokens[brace_idx - 2], TokenTree::Ident(id) if id == "mod")
}

/// Audit the `pub` / `pub(...)` surface of `src/package/authority.rs` directly from its tokenized
/// production stream. Module visibility and type privacy are the capability boundary; this check
/// verifies that private internals stay private and `SealedPackage` exposes zero `pub` fields.
/// Module declarations and the `Withheld` seal link are audited on the raw (unstripped) token
/// stream by `check_authority_seal_link`, and the child seal file by `check_withheld_seal`.
fn check_authority_pub_surface(prod: &[TokenTree]) -> Result<(), String> {
    let forbidden_pub_types = ["RawZip", "SealedEntry", "RecordMeta", "RawDirectory", "RawDirectoryView", "UnconditionalArchiveFatalProof"];
    let forbidden_pub_fns =
        ["open", "seal", "part_bytes", "part_decoded", "part_decode_error", "complete_records_sorted", "raw_directory_view", "set_incomplete"];
    audit_authority_visibility(prod, &forbidden_pub_types, &forbidden_pub_fns)?;

    let sealed_body = find_struct_body(prod, "SealedPackage").ok_or_else(|| "SealedPackage definition not found".to_string())?;
    if sealed_body.iter().any(|tt| matches!(tt, TokenTree::Ident(id) if id == "pub")) {
        return Err("SealedPackage must not expose any pub or pub(...) fields".to_string());
    }
    Ok(())
}

fn skip_fn_modifiers(tokens: &[TokenTree], mut next: usize) -> usize {
    loop {
        match tokens.get(next) {
            Some(TokenTree::Ident(id)) if matches!(id.to_string().as_str(), "const" | "async" | "unsafe") => {
                next += 1;
            }
            Some(TokenTree::Ident(id)) if id == "extern" => {
                next += 1;
                if matches!(
                    tokens.get(next),
                    Some(TokenTree::Literal(lit)) if matches!(litrs::Literal::parse(lit.to_string()), Ok(litrs::Literal::String(_)))
                ) {
                    next += 1;
                }
            }
            _ => return next,
        }
    }
}

fn check_pub_item_at(tokens: &[TokenTree], pub_idx: usize, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    let mut after_vis = pub_idx + 1;
    if matches!(tokens.get(after_vis), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
        after_vis += 1;
    }
    let kw_idx = skip_fn_modifiers(tokens, after_vis);
    let (Some(TokenTree::Ident(kw)), Some(TokenTree::Ident(name))) = (tokens.get(kw_idx), tokens.get(kw_idx + 1)) else {
        return Ok(());
    };
    let kw_s = kw.to_string();
    let name_raw = name.to_string();
    let name_s = normalize_ident_name(&name_raw);
    if kw_idx == after_vis && matches!(kw_s.as_str(), "struct" | "enum") && forbidden_types.contains(&name_s) {
        return Err(format!("{kw_s} {name_s} must remain private to package::authority"));
    }
    if kw_s == "fn" && forbidden_fns.contains(&name_s) {
        return Err(format!("fn {name_s} must remain private to package::authority"));
    }
    Ok(())
}

fn audit_authority_visibility(tokens: &[TokenTree], forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    for (i, tt) in tokens.iter().enumerate() {
        if let TokenTree::Group(g) = tt {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            audit_authority_visibility(&inner, forbidden_types, forbidden_fns)?;
        }
        if matches!(tt, TokenTree::Ident(id) if id == "pub") {
            check_pub_item_at(tokens, i, forbidden_types, forbidden_fns)?;
        }
    }
    Ok(())
}

fn find_struct_body(tokens: &[TokenTree], struct_name: &str) -> Option<Vec<TokenTree>> {
    for i in 0..tokens.len() {
        if is_keyword(tokens, i, "struct")
            && is_ident(tokens, i + 1, struct_name)
            && let Some((_, Some(body))) = find_item_end(tokens, i + 2)
        {
            return Some(body.stream().into_iter().collect());
        }
    }
    None
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// The canonical closed shape of `src/package/authority/withheld_seal.rs` after doc-comment
/// attributes are stripped: exactly three items (the `super::` import, the `Withheld`
/// declaration, and the single `CheckCtx` impl holding `issue_withheld`). Compared token by
/// token with identifiers normalized (`r#` spellings accepted), so any additional item,
/// attribute, rename, visibility change, signature change, or body change fails the audit.
const WITHHELD_SEAL_CANONICAL: &str = r##"
use super::{CheckCtx, InvariantBrand};

#[must_use]
pub struct Withheld<'scope>(InvariantBrand<'scope>);

impl<'scope, 'pkg> CheckCtx<'scope, 'pkg> {
    pub(super) fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Withheld<'scope> {
        if !deduplicate || !self.acc.has_coverage_note(&message) {
            self.acc.note(message);
        }
        self.acc.set_incomplete();
        Withheld(self._brand)
    }
}
"##;

/// Audit the `Withheld` seal file (`src/package/authority/withheld_seal.rs`) on its raw token
/// stream: ZIP/authority quarantine first, then the identifier census, then exact equality
/// with the canonical closed shape (doc-comment attributes stripped).
fn check_withheld_seal(tokens: &[TokenTree]) -> Result<(), String> {
    let audit = audit_tokens(tokens);
    if !audit.zip_and_raw.is_empty() {
        return Err(format!("withheld_seal.rs violates the Withheld seal ZIP quarantine: forbidden ZIP/raw-header tokens {:?}", audit.zip_and_raw));
    }
    if !audit.forbidden_struct_literals.is_empty() {
        return Err(format!(
            "withheld_seal.rs violates the Withheld seal quarantine: forbidden struct literals {:?}",
            audit.forbidden_struct_literals
        ));
    }
    let extra_forbidden: Vec<&str> = audit.forbidden_authority.iter().copied().filter(|name| *name != "Withheld(").collect();
    if !extra_forbidden.is_empty() {
        return Err(format!("withheld_seal.rs violates the Withheld seal quarantine: forbidden authority tokens {extra_forbidden:?}"));
    }

    let stripped = strip_doc_comment_attrs(tokens)?;
    let withheld_idents = count_ident_recursive(&stripped, "Withheld");
    if withheld_idents != 3 {
        return Err(format!(
            "withheld_seal.rs must contain exactly 3 `Withheld` identifiers (declaration, return type, tail constructor) under the closed Withheld seal shape, found {withheld_idents}"
        ));
    }
    let self_idents = count_ident_recursive(&stripped, "Self");
    if self_idents != 0 {
        return Err(format!("withheld_seal.rs must contain 0 `Self` identifiers under the closed Withheld seal shape, found {self_idents}"));
    }
    let expected = parse_tokens(WITHHELD_SEAL_CANONICAL, "withheld_seal canonical shape");
    if !token_streams_eq(&stripped, &expected) {
        return Err("withheld_seal.rs deviates from the closed 3-item Withheld seal shape (single `use super::{CheckCtx, InvariantBrand};`, \
             `#[must_use] pub struct Withheld<'scope>(InvariantBrand<'scope>);`, single `impl CheckCtx` with sole `pub(super) fn issue_withheld`)"
            .to_string());
    }
    Ok(())
}

/// Closed exemption list for inline `#[cfg(test)]` modules in `src/package/authority.rs`.
const AUTHORITY_EXEMPT_TEST_MODS: &[&str] = &["test_support", "tests"];

/// Pin the exact seal link and module census in `src/package/authority.rs` on RAW (unstripped)
/// tokens, so a `#[cfg(test)]` item earlier in the file cannot truncate the scan (the failure mode
/// of the `<`-depth heuristic in `find_item_end`): `authority.rs` must not declare or construct
/// `Withheld` anywhere, must declare no non-test module besides `mod withheld_seal;` (exempting
/// only the closed inline `#[cfg(test)]` module list by attached test attribute), must keep
/// `mod withheld_seal;` private and doc-comment-only, and must re-export `Withheld` through
/// exactly one unconditional top-level `pub use withheld_seal::Withheld;`.
fn check_authority_seal_link(raw: &[TokenTree]) -> Result<(), String> {
    let mut type_decls = 0usize;
    let mut ctor_sites = 0usize;
    scan_withheld_decl_and_ctor_tokens(raw, &mut type_decls, &mut ctor_sites);
    if type_decls != 0 {
        return Err(format!(
            "package/authority.rs must not declare `Withheld` (found {type_decls} declaration(s)); the sole declaration lives in the withheld_seal seal file"
        ));
    }
    if ctor_sites != 0 {
        return Err(format!(
            "package/authority.rs must not construct `Withheld(...)` / `Withheld {{ ... }}` (found {ctor_sites} site(s)); the sole constructor is `CheckCtx::issue_withheld` in the withheld_seal seal file"
        ));
    }

    let mut non_exempt_mods = Vec::new();
    let mut seen_exempt_test_mods = BTreeSet::new();
    collect_non_exempt_mod_decls(raw, true, &mut seen_exempt_test_mods, &mut non_exempt_mods);
    if non_exempt_mods != ["withheld_seal"] {
        return Err(format!(
            "package/authority.rs must declare exactly one non-test module (`mod withheld_seal;`, the Withheld seal link), found non-exempt module declarations {non_exempt_mods:?}"
        ));
    }

    let mut mod_links = 0usize;
    let mut use_links = 0usize;
    let mut i = 0;
    while i < raw.len() {
        if is_keyword(raw, i, "mod") && is_ident(raw, i + 1, "withheld_seal") {
            mod_links += 1;
            if !matches!(raw.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                return Err(
                    "`mod withheld_seal` in package/authority.rs must be an external file module (`mod withheld_seal;`), not an inline module"
                        .to_string(),
                );
            }
            check_seal_mod_link_attrs(raw, i)?;
        }
        if is_keyword(raw, i, "pub")
            && is_keyword(raw, i + 1, "use")
            && is_ident(raw, i + 2, "withheld_seal")
            && is_path_colon_colon(raw, i + 3)
            && is_ident(raw, i + 5, "Withheld")
            && matches!(raw.get(i + 6), Some(TokenTree::Punct(p)) if p.as_char() == ';')
        {
            check_seal_use_link_attrs(raw, i)?;
            use_links += 1;
        }
        i += 1;
    }
    if mod_links != 1 {
        return Err(format!("package/authority.rs must contain exactly one `mod withheld_seal;` seal link, found {mod_links}"));
    }
    if use_links != 1 {
        return Err(format!(
            "package/authority.rs must contain exactly one unconditional top-level `pub use withheld_seal::Withheld;` re-exporting the Withheld seal type, found {use_links}"
        ));
    }
    Ok(())
}

/// Verify the attributes and visibility preceding a top-level `mod withheld_seal;`: walking
/// backwards from the `mod` keyword, only literal `#[doc = "..."]` comment attributes may appear,
/// and no `pub` / `pub(...)` visibility may precede them.
fn check_seal_mod_link_attrs(raw: &[TokenTree], mod_idx: usize) -> Result<(), String> {
    let mut j = mod_idx;
    while j >= 2 {
        let (Some(TokenTree::Punct(hash)), Some(TokenTree::Group(g))) = (raw.get(j - 2), raw.get(j - 1)) else { break };
        if hash.as_char() != '#' || g.delimiter() != Delimiter::Bracket {
            break;
        }
        if !group_is_doc_comment_attr(g) {
            return Err("`mod withheld_seal;` in package/authority.rs must not carry cfg/cfg_attr or non-comment doc/other attributes".to_string());
        }
        j -= 2;
    }
    let prev = if j >= 1 { raw.get(j - 1) } else { None };
    let prev2 = if j >= 2 { raw.get(j - 2) } else { None };
    if matches!(prev, Some(TokenTree::Ident(id)) if id == "pub")
        || (matches!(prev, Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
            && matches!(prev2, Some(TokenTree::Ident(id)) if id == "pub"))
    {
        return Err("`mod withheld_seal;` in package/authority.rs must be private (no `pub` visibility on the Withheld seal link)".to_string());
    }
    Ok(())
}

/// Verify the attributes immediately preceding a top-level `pub use withheld_seal::Withheld;`:
/// walking backwards from `pub`, only literal `#[doc = "..."]` comment attributes may appear so
/// the re-export cannot be disabled (`#[cfg(any())]`), test-gated (`#[cfg(test)]`), or hidden
/// (`#[doc(hidden)]`).
fn check_seal_use_link_attrs(raw: &[TokenTree], pub_idx: usize) -> Result<(), String> {
    let mut j = pub_idx;
    while j >= 2 {
        let (Some(TokenTree::Punct(hash)), Some(TokenTree::Group(g))) = (raw.get(j - 2), raw.get(j - 1)) else { break };
        if hash.as_char() != '#' || g.delimiter() != Delimiter::Bracket {
            break;
        }
        if !group_is_doc_comment_attr(g) {
            return Err(
                "`pub use withheld_seal::Withheld;` in package/authority.rs must be unconditional (no cfg/cfg_attr or non-comment doc/other attributes)"
                    .to_string(),
            );
        }
        j -= 2;
    }
    Ok(())
}

/// Match ONLY the exact doc-comment attribute form `doc = <string literal>`.
fn group_is_doc_comment_attr(group: &proc_macro2::Group) -> bool {
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    matches!(
        inner.as_slice(),
        [TokenTree::Ident(id), TokenTree::Punct(eq), TokenTree::Literal(lit)]
            if id == "doc"
                && eq.as_char() == '='
                && matches!(litrs::Literal::parse(lit.to_string()), Ok(litrs::Literal::String(_)))
    )
}

/// Match any attribute whose leading identifier is `doc` (used to reject non-comment `doc`
/// attribute forms such as `#[doc(hidden)]` or `#[doc = stringify!(Self)]`).
fn group_is_any_doc_attr(group: &proc_macro2::Group) -> bool {
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    matches!(inner.first(), Some(TokenTree::Ident(id)) if ident_eq_normalized(id, "doc"))
}

/// Recursively count `Withheld` type declarations (`struct`/`enum`/`union`/`type` immediately
/// followed by the name) and constructor sites (`Withheld` immediately followed by a
/// parenthesized or braced group) in a raw token stream.
fn scan_withheld_decl_and_ctor_tokens(tokens: &[TokenTree], type_decls: &mut usize, ctor_sites: &mut usize) {
    for (idx, tt) in tokens.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) => {
                if matches!(id.to_string().as_str(), "struct" | "enum" | "union" | "type")
                    && matches!(tokens.get(idx + 1), Some(TokenTree::Ident(next)) if ident_eq_normalized(next, "Withheld"))
                {
                    *type_decls += 1;
                }
                if ident_eq_normalized(id, "Withheld")
                    && matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if matches!(g.delimiter(), Delimiter::Parenthesis | Delimiter::Brace))
                {
                    *ctor_sites += 1;
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                scan_withheld_decl_and_ctor_tokens(&inner, type_decls, ctor_sites);
            }
            _ => {}
        }
    }
}

fn has_attached_cfg_test(tokens: &[TokenTree], item_idx: usize) -> bool {
    let mut j = item_idx;
    while j >= 2 {
        let (Some(TokenTree::Punct(hash)), Some(TokenTree::Group(g))) = (tokens.get(j - 2), tokens.get(j - 1)) else { break };
        if hash.as_char() != '#' || g.delimiter() != Delimiter::Bracket {
            break;
        }
        if group_is_cfg_test(g) {
            return true;
        }
        j -= 2;
    }
    false
}

/// Collect the names of all module declarations in a raw token stream (recursively), exempting
/// only the closed top-level inline `#[cfg(test)]` modules in `AUTHORITY_EXEMPT_TEST_MODS` (at
/// most once each) by their attached `#[cfg(test)]` attribute.
fn collect_non_exempt_mod_decls(tokens: &[TokenTree], is_top_level: bool, seen_exempt: &mut BTreeSet<String>, out: &mut Vec<String>) {
    for (idx, tt) in tokens.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) if id == "mod" => {
                if let Some(TokenTree::Ident(name)) = tokens.get(idx + 1) {
                    let norm = normalize_ident_name(&name.to_string()).to_string();
                    let is_inline = matches!(tokens.get(idx + 2), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace);
                    let is_exempt = is_top_level
                        && is_inline
                        && AUTHORITY_EXEMPT_TEST_MODS.contains(&norm.as_str())
                        && has_attached_cfg_test(tokens, idx)
                        && seen_exempt.insert(norm.clone());
                    if !is_exempt {
                        out.push(norm);
                    }
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                collect_non_exempt_mod_decls(&inner, false, seen_exempt, out);
            }
            _ => {}
        }
    }
}

fn count_ident_recursive(tokens: &[TokenTree], expected: &str) -> usize {
    let mut count = 0usize;
    for tt in tokens {
        match tt {
            TokenTree::Ident(id) if ident_eq_normalized(id, expected) => count += 1,
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                count += count_ident_recursive(&inner, expected);
            }
            _ => {}
        }
    }
    count
}

/// Remove literal doc-comment attributes (`#[doc = "..."]` and `#![doc = "..."]`) at every
/// nesting level, rejecting any other `#[doc...]` / `#![doc...]` attribute form before stripping
/// or counting and leaving all other tokens untouched.
fn strip_doc_comment_attrs(tokens: &[TokenTree]) -> Result<Vec<TokenTree>, String> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if let Some((attr_len, g)) = doc_attr_at(tokens, i) {
            if group_is_doc_comment_attr(g) {
                i += attr_len;
                continue;
            }
            if group_is_any_doc_attr(g) {
                return Err(
                    "withheld_seal.rs must not contain non-comment `doc` attributes (only literal `#[doc = \"...\"]` doc comments are allowed in the Withheld seal)"
                        .to_string(),
                );
            }
        }
        match &tokens[i] {
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let stripped = strip_doc_comment_attrs(&inner)?;
                let rebuilt: TokenStream = stripped.into_iter().collect();
                out.push(TokenTree::Group(proc_macro2::Group::new(g.delimiter(), rebuilt)));
            }
            other => out.push(other.clone()),
        }
        i += 1;
    }
    Ok(out)
}

fn doc_attr_at(tokens: &[TokenTree], i: usize) -> Option<(usize, &proc_macro2::Group)> {
    if !matches!(&tokens[i], TokenTree::Punct(p) if p.as_char() == '#') {
        return None;
    }
    if let Some(TokenTree::Group(g)) = tokens.get(i + 1)
        && g.delimiter() == Delimiter::Bracket
    {
        return Some((2, g));
    }
    if matches!(tokens.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        && let Some(TokenTree::Group(g)) = tokens.get(i + 2)
        && g.delimiter() == Delimiter::Bracket
    {
        return Some((3, g));
    }
    None
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "gen"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "try"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
    )
}

fn idents_eq_preserving_keywords(a: &proc_macro2::Ident, b: &proc_macro2::Ident) -> bool {
    let sa = a.to_string();
    let sb = b.to_string();
    if is_rust_keyword(&sa) || is_rust_keyword(&sb) { sa == sb } else { normalize_ident_name(&sa) == normalize_ident_name(&sb) }
}

fn is_compound_punct_pair(c1: char, c2: char) -> bool {
    matches!(
        (c1, c2),
        (':', ':')
            | ('-', '>')
            | ('=', '>')
            | ('|', '|')
            | ('&', '&')
            | ('=', '=')
            | ('!', '=')
            | ('<', '=')
            | ('>', '=')
            | ('<', '<')
            | ('>', '>')
            | ('+', '=')
            | ('-', '=')
            | ('*', '=')
            | ('/', '=')
            | ('%', '=')
            | ('^', '=')
            | ('&', '=')
            | ('|', '=')
            | ('.', '.')
            | ('.', '=')
            | ('#', '!')
    )
}

/// Token-by-token equality preserving Rust keyword spelling and the jointness required within
/// compound punctuation tokens (`::`, `->`, `||`, etc.), while allowing raw-identifier (`r#...`)
/// spellings of ordinary identifiers and non-compound punctuation spacing.
fn token_streams_eq(a: &[TokenTree], b: &[TokenTree]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for (idx, (ta, tb)) in a.iter().zip(b.iter()).enumerate() {
        let matched = match (ta, tb) {
            (TokenTree::Ident(ia), TokenTree::Ident(ib)) => idents_eq_preserving_keywords(ia, ib),
            (TokenTree::Punct(pa), TokenTree::Punct(pb)) => puncts_eq_at(a, b, idx, pa, pb),
            (TokenTree::Literal(la), TokenTree::Literal(lb)) => la.to_string() == lb.to_string(),
            (TokenTree::Group(ga), TokenTree::Group(gb)) => {
                ga.delimiter() == gb.delimiter()
                    && token_streams_eq(&ga.stream().into_iter().collect::<Vec<_>>(), &gb.stream().into_iter().collect::<Vec<_>>())
            }
            _ => false,
        };
        if !matched {
            return false;
        }
    }
    true
}

fn puncts_eq_at(a: &[TokenTree], b: &[TokenTree], idx: usize, pa: &proc_macro2::Punct, pb: &proc_macro2::Punct) -> bool {
    if pa.as_char() != pb.as_char() {
        return false;
    }
    if let (Some(TokenTree::Punct(na)), Some(TokenTree::Punct(nb))) = (a.get(idx + 1), b.get(idx + 1))
        && na.as_char() == nb.as_char()
        && is_compound_punct_pair(pa.as_char(), na.as_char())
    {
        return pa.spacing() == pb.spacing();
    }
    true
}
