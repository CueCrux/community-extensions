// Build + sign the community-extensions registry index.
//
// Reads `curator/keypair.json` (deterministic dev seed), enumerates
// the manifest.json files specified in `entries.json`, computes their
// SHA-256, builds a `CommunityExtensionsIndex` document, signs it
// with the curator key, and writes `index.json` at the repo root.
//
// Self-contained — does not depend on the Crux daemon source. The
// registry index schema is intentionally inlined here so this repo
// can be cloned + built without a sibling Crux/ checkout. The schema
// matches `crux_integrations::CommunityExtensionsIndex` byte-for-byte;
// the daemon's `corecruxctl extensions sync` uses the same types.

use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

const COMMUNITY_REGISTRY_SCHEMA_V1: &str = "crux.community-extensions.index.v1";

// ── Schema (mirrors crux_integrations::CommunityExtensionsIndex) ────────

#[derive(Debug, Serialize)]
struct SignatureEnvelope {
    alg: String,
    passport_fpr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_key_hex: Option<String>,
    sig: String,
}

#[derive(Debug, Serialize)]
struct CommunityExtensionEntry {
    id: String,
    name: String,
    version: String,
    summary: String,
    manifest_url: String,
    manifest_sha256: String,
    repo_url: String,
    kind: String,
    trust_tier: String,
}

#[derive(Debug, Serialize)]
struct CommunityExtensionsIndex {
    schema: String,
    updated_at_unix_ms: u64,
    curator_passport_fpr: String,
    entries: Vec<CommunityExtensionEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<SignatureEnvelope>,
}

// Field-order MUST match crux_integrations::CommunityIndexSigningPayload
// exactly. Declaration order is wire order under serde::Serialize.
#[derive(Debug, Serialize)]
struct CommunityIndexSigningPayload<'a> {
    schema: &'a str,
    updated_at_unix_ms: u64,
    curator_passport_fpr: &'a str,
    entries: &'a [CommunityExtensionEntry],
}

#[derive(Debug, Deserialize)]
struct CuratorKeypair {
    signing_key_seed_hex: String,
    passport_fpr_label: String,
}

#[derive(Debug, Deserialize)]
struct EntryDescriptor {
    id: String,
    name: String,
    version: String,
    summary: String,
    manifest_url: String,
    manifest_local_path: String,
    repo_url: String,
    kind: String,
    trust_tier: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn fingerprint_from_pubkey(verifying_key: &ed25519_dalek::VerifyingKey) -> String {
    let h = blake3::hash(&verifying_key.to_bytes());
    format!("p_{}", hex::encode(&h.as_bytes()[..16]))
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let repo_root = std::env::current_dir()?
        .ancestors()
        .find(|p| p.join("entries.json").exists() && p.join("curator").exists())
        .map(Path::to_path_buf)
        .ok_or("could not find repo root (looked for entries.json + curator/)")?;
    let keypair_path = repo_root.join("curator").join("keypair.json");
    let entries_path = repo_root.join("entries.json");
    let dest = repo_root.join("index.json");

    println!("repo root:    {}", repo_root.display());
    println!("keypair:      {}", keypair_path.display());
    println!("entries spec: {}", entries_path.display());
    println!("dest:         {}", dest.display());
    println!();

    let kp: CuratorKeypair = serde_json::from_slice(&std::fs::read(&keypair_path)?)?;
    let seed: [u8; 32] = hex::decode(&kp.signing_key_seed_hex)?
        .try_into()
        .map_err(|_| "signing_key_seed_hex must be 32 bytes hex")?;
    let signing_key = SigningKey::from_bytes(&seed);
    let curator_fpr = fingerprint_from_pubkey(&signing_key.verifying_key());
    let public_key_hex = hex::encode(signing_key.verifying_key().to_bytes());
    println!("curator fingerprint: {} (label: {})", curator_fpr, kp.passport_fpr_label);
    println!("curator pubkey:      {}", public_key_hex);

    let descriptors: Vec<EntryDescriptor> = serde_json::from_slice(&std::fs::read(&entries_path)?)?;
    let mut entries = Vec::with_capacity(descriptors.len());

    for desc in descriptors {
        let manifest_path = repo_root.join(&desc.manifest_local_path);
        let manifest_bytes = std::fs::read(&manifest_path)
            .map_err(|e| format!("read {} failed: {e}", manifest_path.display()))?;
        let sha = sha256_hex(&manifest_bytes);
        println!(
            "  + {:<32} {} ({} bytes, sha {}…)",
            desc.id,
            desc.version,
            manifest_bytes.len(),
            &sha[..16]
        );
        entries.push(CommunityExtensionEntry {
            id: desc.id,
            name: desc.name,
            version: desc.version,
            summary: desc.summary,
            manifest_url: desc.manifest_url,
            manifest_sha256: sha,
            repo_url: desc.repo_url,
            kind: desc.kind,
            trust_tier: desc.trust_tier,
        });
    }

    let updated_at = now_unix_ms();
    let payload = CommunityIndexSigningPayload {
        schema: COMMUNITY_REGISTRY_SCHEMA_V1,
        updated_at_unix_ms: updated_at,
        curator_passport_fpr: &curator_fpr,
        entries: &entries,
    };
    let payload_bytes = serde_json::to_vec(&payload)?;
    let signature = signing_key.sign(&payload_bytes);
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(signature.to_bytes());

    let index = CommunityExtensionsIndex {
        schema: COMMUNITY_REGISTRY_SCHEMA_V1.to_string(),
        updated_at_unix_ms: updated_at,
        curator_passport_fpr: curator_fpr.clone(),
        entries,
        signature: Some(SignatureEnvelope {
            alg: "ed25519".to_string(),
            passport_fpr: curator_fpr,
            public_key_hex: Some(public_key_hex),
            sig: sig_b64,
        }),
    };
    let json = serde_json::to_string_pretty(&index)?;
    std::fs::write(&dest, &json)?;
    println!();
    println!("Wrote {} ({} bytes, {} entries).", dest.display(), json.len(), index.entries.len());
    Ok(())
}
