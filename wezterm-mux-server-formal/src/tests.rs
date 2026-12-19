/// Every export carries claims, and every claim is proved, resting on no
/// `sorry`.
#[test]
fn every_export_carries_claims_and_every_claim_is_proved() {
    let assurance = crate::meta::assurance();
    let exports = crate::meta::declarations();
    assert_eq!(
        exports
            .iter()
            .map(|export| export.lean_name)
            .collect::<Vec<_>>(),
        [
            "Startup.Interlock.report",
            "Startup.Interlock.run",
            "Startup.Interlock.step",
        ]
    );
    for export in exports {
        let claims: Vec<_> = assurance.claims_about(export.lean_name).collect();
        assert!(!claims.is_empty(), "{} carries no claim", export.lean_name);
    }
    for claim in assurance.claims {
        assert_eq!(
            claim.status,
            lungo::ClaimStatus::Proved,
            "{} is not proved",
            claim.name
        );
        assert!(
            !claim.evidence_axioms.contains(&"sorryAx"),
            "{} rests on sorry",
            claim.name
        );
    }
}

/// The generated code, the Lean it was generated from and the runtime it is
/// built against name one lungo: the release that generated `src/generated`
/// is the runtime the manifest pins and the lungo Lean package the Lean
/// project requires and locks, and the Lean it was compiled with is the one
/// `lean/lean-toolchain` names. A pin moved without the others, or without
/// generating again, fails here.
#[test]
fn the_generated_code_its_lean_and_its_runtime_name_one_lungo() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let named = |file: &str, prefix: &str, suffix: &str| -> String {
        let text = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("{file}: {error}"));
        let found: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix(prefix)?.strip_suffix(suffix))
            .collect();
        assert_eq!(
            found.len(),
            1,
            "{file} has {} lines `{prefix}…{suffix}`, not one: {found:?}",
            found.len()
        );
        found[0].to_owned()
    };
    let generator = crate::meta::GENERATOR_VERSION;
    for (file, prefix, suffix, what) in [
        (
            "Cargo.toml",
            "lungo = \"=",
            "\"",
            "the lungo runtime it builds against",
        ),
        (
            "lean/lakefile.toml",
            "rev = \"v",
            "\"",
            "the lungo Lean package it requires",
        ),
        (
            "lean/lake-manifest.json",
            "\"inputRev\": \"v",
            "\",",
            "the lungo Lean package it locks",
        ),
    ] {
        assert_eq!(
            named(file, prefix, suffix),
            generator,
            "{file} names {what}, which is not lungo {generator}, the release that generated src/generated"
        );
    }
    assert_eq!(
        named("lean/lean-toolchain", "leanprover/lean4:v", ""),
        crate::meta::LEAN_VERSION,
        "lean/lean-toolchain is not the Lean src/generated was compiled with"
    );
}
