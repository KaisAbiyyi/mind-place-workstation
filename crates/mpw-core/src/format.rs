//! Pinned Curated Node Format (CNF) specification metadata and bounds (ADR-002).
//!
//! Full CNF dialect serialization, JSONL op-log appending, and ingest-gate
//! verification are implemented in `MPW-WP02`.

use serde::{Deserialize, Serialize};

/// Upstream Mind Place CNF specification version pinned by MPW (ADR-002).
pub const CNF_SPEC_VERSION: &str = "cnf-v1";

/// MPW dialect version built atop [`CNF_SPEC_VERSION`] with local `kind: rule`.
pub const CNF_DIALECT_VERSION: &str = "mpw-cnf-v1-draft";

/// Canonical owner repository of the CNF specification.
pub const CNF_UPSTREAM_REPO: &str = "KaisAbiyyi/mind-place";

/// Path of the CNF specification proposal in the upstream Mind Place repository.
pub const CNF_UPSTREAM_DOC_PATH: &str = "docs/curation/CURATED-NODE-FORMAT.md";

/// Upstream PR number introducing [`CNF_UPSTREAM_DOC_PATH`].
pub const CNF_UPSTREAM_DOC_PR: u64 = 218;

/// Pinned commit SHA of [`CNF_UPSTREAM_DOC_PATH`] in upstream PR #218.
pub const CNF_UPSTREAM_DOC_SHA: &str = "4c4983ec68cb112f067dce6a35a541bbbb1856f3";

/// Pinned `main` commit SHA in Mind Place carrying `MP-R1-WP03` (`curated.rs`).
pub const CNF_UPSTREAM_STORE_SHA: &str = "62b5579bd4235695a2a989744ed99eaddb092791";

/// Domain-separation prefix for Mind Place stable source identity (`src:v1:<sha256>`).
pub const STABLE_SOURCE_IDENTITY_DOMAIN: &str = "mind-place:source-identity:v1\0";

/// Local MPW dialect extensions pending CNF v1.1 upstream proposal (`MPW-WP19`).
pub const LOCAL_DIALECT_EXTENSIONS: &[&str] = &["kind:rule"];

/// Size and cardinality bounds shared with upstream CNF v1 (`CURATED-NODE-FORMAT.md` §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CnfLimits {
    pub max_shards_per_generation: usize,
    pub max_records_per_shard: usize,
    pub max_records_per_append: usize,
    pub max_record_bytes: usize,
    pub max_evidence_spans_per_record: usize,
    pub max_node_title_chars: usize,
    pub max_node_summary_chars: usize,
    pub max_node_body_bytes: usize,
    pub max_node_attrs: usize,
    pub max_node_aliases: usize,
    pub max_evidence_quote_bytes: usize,
}

/// Pinned CNF v1 limits matching `crates/state-core/src/curated.rs` in Mind Place.
pub const CNF_V1_LIMITS: CnfLimits = CnfLimits {
    max_shards_per_generation: 64,
    max_records_per_shard: 2_000,
    max_records_per_append: 200,
    max_record_bytes: 8 * 1024,
    max_evidence_spans_per_record: 16,
    max_node_title_chars: 120,
    max_node_summary_chars: 400,
    max_node_body_bytes: 4 * 1024,
    max_node_attrs: 16,
    max_node_aliases: 16,
    max_evidence_quote_bytes: 8 * 1024,
};

/// Pinned CNF specification descriptor returned by runtime manifests and health checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormatPin {
    pub spec_version: &'static str,
    pub dialect_version: &'static str,
    pub upstream_repo: &'static str,
    pub upstream_doc_path: &'static str,
    pub upstream_doc_pr: u64,
    pub upstream_doc_sha: &'static str,
    pub upstream_store_sha: &'static str,
    pub source_identity_domain: &'static str,
    pub local_extensions: &'static [&'static str],
    pub limits: CnfLimits,
}

/// Returns the pinned CNF format descriptor for this build of `mpw-core`.
pub const fn pinned_cnf_format() -> FormatPin {
    FormatPin {
        spec_version: CNF_SPEC_VERSION,
        dialect_version: CNF_DIALECT_VERSION,
        upstream_repo: CNF_UPSTREAM_REPO,
        upstream_doc_path: CNF_UPSTREAM_DOC_PATH,
        upstream_doc_pr: CNF_UPSTREAM_DOC_PR,
        upstream_doc_sha: CNF_UPSTREAM_DOC_SHA,
        upstream_store_sha: CNF_UPSTREAM_STORE_SHA,
        source_identity_domain: STABLE_SOURCE_IDENTITY_DOMAIN,
        local_extensions: LOCAL_DIALECT_EXTENSIONS,
        limits: CNF_V1_LIMITS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_format_matches_cnf_v1_bounds() {
        let pin = pinned_cnf_format();
        assert_eq!(pin.spec_version, "cnf-v1");
        assert_eq!(pin.dialect_version, "mpw-cnf-v1-draft");
        assert_eq!(pin.limits.max_record_bytes, 8 * 1024);
        assert_eq!(pin.limits.max_evidence_spans_per_record, 16);
        assert_eq!(pin.limits.max_node_title_chars, 120);
        assert_eq!(pin.limits.max_node_summary_chars, 400);
        assert_eq!(pin.limits.max_node_body_bytes, 4 * 1024);
        assert_eq!(pin.local_extensions, &["kind:rule"]);
    }
}
