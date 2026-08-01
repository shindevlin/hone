//! Deterministic inference conformance contract proposal.
//!
//! This module commits to execution inputs and defines deterministic comparison
//! rules. It does not execute a model, download artifacts, or activate a runtime.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const INFERENCE_CONFORMANCE_V1_DOMAIN: &[u8] = b"HONE:INFERENCE-CONFORMANCE:V1";
pub const FIXED_I64_VECTOR_V1: &str = "fixed-i64-vector-be-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InferenceConformanceV1Gate {
    pub first_epoch: Option<u64>,
}

impl InferenceConformanceV1Gate {
    pub const OFF: Self = Self { first_epoch: None };

    pub fn enabled_at(self, epoch: u64) -> bool {
        matches!(self.first_epoch, Some(first) if epoch >= first)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ConformanceProfileV1 {
    Strict,
    /// Compare canonical signed fixed-point i64 vectors component by component.
    /// `scale` states the fixed-point denominator and is consensus-bound metadata.
    MaxAbsoluteDelta {
        scale: u64,
        max_delta: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceArtifactSetV1 {
    pub runtime_sha256: [u8; 32],
    pub model_manifest_sha256: [u8; 32],
    pub tokenizer_sha256: [u8; 32],
    pub weights_sha256: [u8; 32],
    pub content_bundle_sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceConformanceContractV1 {
    pub chain_id: String,
    pub contract_version: u16,
    pub artifacts: InferenceArtifactSetV1,
    pub backend_id: String,
    pub execution_profile_id: String,
    pub input_encoding: String,
    pub output_encoding: String,
    pub reference_input_sha256: [u8; 32],
    pub reference_output_sha256: [u8; 32],
    pub profile: ConformanceProfileV1,
}

impl InferenceConformanceContractV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.chain_id.is_empty() || self.contract_version != 1 {
            return Err("invalid chain or contract version");
        }
        for value in [
            &self.backend_id,
            &self.execution_profile_id,
            &self.input_encoding,
            &self.output_encoding,
        ] {
            if value.is_empty() || value.len() > 128 || !value.bytes().all(valid_identifier_byte) {
                return Err("invalid conformance identifier");
            }
        }
        if let ConformanceProfileV1::MaxAbsoluteDelta { scale, .. } = self.profile {
            if scale == 0 || self.output_encoding != FIXED_I64_VECTOR_V1 {
                return Err("tolerance profile requires fixed i64 output and nonzero scale");
            }
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let mut out = INFERENCE_CONFORMANCE_V1_DOMAIN.to_vec();
        put(&mut out, self.chain_id.as_bytes());
        out.extend_from_slice(&self.contract_version.to_be_bytes());
        out.extend_from_slice(&self.artifacts.runtime_sha256);
        out.extend_from_slice(&self.artifacts.model_manifest_sha256);
        out.extend_from_slice(&self.artifacts.tokenizer_sha256);
        out.extend_from_slice(&self.artifacts.weights_sha256);
        out.extend_from_slice(&self.artifacts.content_bundle_sha256);
        put(&mut out, self.backend_id.as_bytes());
        put(&mut out, self.execution_profile_id.as_bytes());
        put(&mut out, self.input_encoding.as_bytes());
        put(&mut out, self.output_encoding.as_bytes());
        out.extend_from_slice(&self.reference_input_sha256);
        out.extend_from_slice(&self.reference_output_sha256);
        match self.profile {
            ConformanceProfileV1::Strict => out.push(0),
            ConformanceProfileV1::MaxAbsoluteDelta { scale, max_delta } => {
                out.push(1);
                out.extend_from_slice(&scale.to_be_bytes());
                out.extend_from_slice(&max_delta.to_be_bytes());
            }
        }
        Ok(out)
    }

    pub fn root(&self) -> Result<[u8; 32], &'static str> {
        Ok(Sha256::digest(self.canonical_bytes()?).into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceObservationV1 {
    pub contract_root: [u8; 32],
    pub input_sha256: [u8; 32],
    pub output_sha256: [u8; 32],
    pub backend_id: String,
    pub execution_profile_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum VerifierConformanceOutcomeV1 {
    Conformant,
    ContractMismatch,
    InputMismatch,
    BackendProfileMismatch,
    OutputCommitmentMismatch,
    InvalidCanonicalOutput,
    ValueMismatch { index: u32, absolute_delta: u64, allowed_delta: u64 },
}

pub fn evaluate_conformance_v1(
    contract: &InferenceConformanceContractV1,
    observation: &ConformanceObservationV1,
    reference_output: &[u8],
    observed_output: &[u8],
) -> Result<VerifierConformanceOutcomeV1, &'static str> {
    contract.validate()?;
    if observation.contract_root != contract.root()? {
        return Ok(VerifierConformanceOutcomeV1::ContractMismatch);
    }
    if observation.input_sha256 != contract.reference_input_sha256 {
        return Ok(VerifierConformanceOutcomeV1::InputMismatch);
    }
    if observation.backend_id != contract.backend_id
        || observation.execution_profile_id != contract.execution_profile_id
    {
        return Ok(VerifierConformanceOutcomeV1::BackendProfileMismatch);
    }
    if Sha256::digest(reference_output).as_slice() != contract.reference_output_sha256
        || Sha256::digest(observed_output).as_slice() != observation.output_sha256
    {
        return Ok(VerifierConformanceOutcomeV1::OutputCommitmentMismatch);
    }
    match contract.profile {
        ConformanceProfileV1::Strict => {
            if reference_output == observed_output {
                Ok(VerifierConformanceOutcomeV1::Conformant)
            } else {
                Ok(VerifierConformanceOutcomeV1::ValueMismatch {
                    index: first_byte_difference(reference_output, observed_output),
                    absolute_delta: 1,
                    allowed_delta: 0,
                })
            }
        }
        ConformanceProfileV1::MaxAbsoluteDelta { max_delta, .. } => {
            let Some(reference) = decode_fixed_i64_vector(reference_output) else {
                return Ok(VerifierConformanceOutcomeV1::InvalidCanonicalOutput);
            };
            let Some(observed) = decode_fixed_i64_vector(observed_output) else {
                return Ok(VerifierConformanceOutcomeV1::InvalidCanonicalOutput);
            };
            if reference.len() != observed.len() {
                return Ok(VerifierConformanceOutcomeV1::InvalidCanonicalOutput);
            }
            for (index, (expected, actual)) in reference.into_iter().zip(observed).enumerate() {
                let delta = expected.abs_diff(actual);
                if delta > max_delta {
                    return Ok(VerifierConformanceOutcomeV1::ValueMismatch {
                        index: index as u32,
                        absolute_delta: delta,
                        allowed_delta: max_delta,
                    });
                }
            }
            Ok(VerifierConformanceOutcomeV1::Conformant)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceConformanceActivationV1 {
    pub chain_id: String,
    pub protocol_version: u16,
    pub contract_root: [u8; 32],
    pub first_epoch: u64,
    pub authority_policy_root: [u8; 32],
    pub nonce: u64,
    pub expires_epoch: u64,
}

impl InferenceConformanceActivationV1 {
    pub fn signing_bytes(&self, current_epoch: u64) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() || self.protocol_version != 1 {
            return Err("invalid activation chain or version");
        }
        if self.first_epoch <= current_epoch || self.expires_epoch < self.first_epoch {
            return Err("activation must be future and unexpired");
        }
        let mut out = b"HONE:INFERENCE-CONFORMANCE-ACTIVATION:V1".to_vec();
        put(&mut out, self.chain_id.as_bytes());
        out.extend_from_slice(&self.protocol_version.to_be_bytes());
        out.extend_from_slice(&self.contract_root);
        out.extend_from_slice(&self.first_epoch.to_be_bytes());
        out.extend_from_slice(&self.authority_policy_root);
        out.extend_from_slice(&self.nonce.to_be_bytes());
        out.extend_from_slice(&self.expires_epoch.to_be_bytes());
        Ok(out)
    }
}

pub fn encode_fixed_i64_vector(values: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + values.len() * 8);
    out.extend_from_slice(&(values.len() as u32).to_be_bytes());
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out
}

fn decode_fixed_i64_vector(bytes: &[u8]) -> Option<Vec<i64>> {
    let count = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    if bytes.len() != 4usize.checked_add(count.checked_mul(8)?)? {
        return None;
    }
    Some(bytes[4..].chunks_exact(8)
        .map(|chunk| i64::from_be_bytes(chunk.try_into().expect("exact chunk")))
        .collect())
}

fn first_byte_difference(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len())) as u32
}

fn valid_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'/')
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract(profile: ConformanceProfileV1, output: &[u8]) -> InferenceConformanceContractV1 {
        InferenceConformanceContractV1 {
            chain_id: "hone-testnet".into(), contract_version: 1,
            artifacts: InferenceArtifactSetV1 {
                runtime_sha256: [1; 32], model_manifest_sha256: [2; 32],
                tokenizer_sha256: [3; 32], weights_sha256: [4; 32],
                content_bundle_sha256: [5; 32],
            },
            backend_id: "candle-cpu-v1".into(),
            execution_profile_id: "fp32-single-thread-v1".into(),
            input_encoding: "utf8-nfc-v1".into(),
            output_encoding: if matches!(profile, ConformanceProfileV1::Strict) {
                "utf8-v1".into()
            } else { FIXED_I64_VECTOR_V1.into() },
            reference_input_sha256: Sha256::digest(b"hello").into(),
            reference_output_sha256: Sha256::digest(output).into(), profile,
        }
    }

    fn observation(c: &InferenceConformanceContractV1, output: &[u8]) -> ConformanceObservationV1 {
        ConformanceObservationV1 { contract_root: c.root().unwrap(),
            input_sha256: c.reference_input_sha256, output_sha256: Sha256::digest(output).into(),
            backend_id: c.backend_id.clone(), execution_profile_id: c.execution_profile_id.clone() }
    }

    #[test]
    fn gate_is_off_by_default() {
        assert!(!InferenceConformanceV1Gate::OFF.enabled_at(u64::MAX));
        assert!(InferenceConformanceV1Gate { first_epoch: Some(9) }.enabled_at(9));
    }

    #[test]
    fn golden_contract_serialization_is_locked() {
        let c = contract(ConformanceProfileV1::Strict, b"world");
        assert_eq!(hex::encode(c.root().unwrap()), "ebc167565de6c866b54da28e582464f4a8eda7950ca63ddd6f881bbd680f9899");
    }

    #[test]
    fn every_execution_and_artifact_field_mutates_root() {
        let base = contract(ConformanceProfileV1::Strict, b"world");
        let root = base.root().unwrap();
        let mut variants = Vec::new();
        let mut v=base.clone();v.artifacts.runtime_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.artifacts.model_manifest_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.artifacts.tokenizer_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.artifacts.weights_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.artifacts.content_bundle_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.backend_id.push('x');variants.push(v);
        let mut v=base.clone();v.execution_profile_id.push('x');variants.push(v);
        let mut v=base.clone();v.chain_id.push('x');variants.push(v);
        let mut v=base.clone();v.input_encoding.push('x');variants.push(v);
        let mut v=base.clone();v.output_encoding.push('x');variants.push(v);
        let mut v=base.clone();v.reference_input_sha256[0]^=1;variants.push(v);
        let mut v=base.clone();v.reference_output_sha256[0]^=1;variants.push(v);
        for variant in variants { assert_ne!(variant.root().unwrap(), root); }
    }

    #[test]
    fn strict_and_tolerance_profiles_cannot_cross_validate() {
        let bytes = encode_fixed_i64_vector(&[100, -50]);
        let strict = contract(ConformanceProfileV1::Strict, &bytes);
        let tolerant = contract(ConformanceProfileV1::MaxAbsoluteDelta { scale: 1_000, max_delta: 2 }, &bytes);
        assert_ne!(strict.root().unwrap(), tolerant.root().unwrap());
        let obs = observation(&strict, &bytes);
        assert_eq!(evaluate_conformance_v1(&tolerant, &obs, &bytes, &bytes).unwrap(),
            VerifierConformanceOutcomeV1::ContractMismatch);
    }

    #[test]
    fn tolerance_boundary_and_mismatch_are_deterministic() {
        let reference = encode_fixed_i64_vector(&[100, -50]);
        let within = encode_fixed_i64_vector(&[102, -52]);
        let outside = encode_fixed_i64_vector(&[103, -50]);
        let c = contract(ConformanceProfileV1::MaxAbsoluteDelta { scale: 1_000, max_delta: 2 }, &reference);
        assert_eq!(evaluate_conformance_v1(&c, &observation(&c, &within), &reference, &within).unwrap(),
            VerifierConformanceOutcomeV1::Conformant);
        assert_eq!(evaluate_conformance_v1(&c, &observation(&c, &outside), &reference, &outside).unwrap(),
            VerifierConformanceOutcomeV1::ValueMismatch { index: 0, absolute_delta: 3, allowed_delta: 2 });
    }

    #[test]
    fn adversary_cannot_lie_about_bytes_or_smuggle_malformed_vector() {
        let reference = encode_fixed_i64_vector(&[7]);
        let candidate = encode_fixed_i64_vector(&[7]);
        let c = contract(ConformanceProfileV1::MaxAbsoluteDelta { scale: 100, max_delta: 0 }, &reference);
        let mut obs = observation(&c, b"different");
        assert_eq!(evaluate_conformance_v1(&c, &obs, &reference, &candidate).unwrap(),
            VerifierConformanceOutcomeV1::OutputCommitmentMismatch);
        let malformed = vec![0, 0, 0, 2, 0];
        obs.output_sha256 = Sha256::digest(&malformed).into();
        assert_eq!(evaluate_conformance_v1(&c, &obs, &reference, &malformed).unwrap(),
            VerifierConformanceOutcomeV1::InvalidCanonicalOutput);
    }

    #[test]
    fn activation_binds_version_epoch_policy_nonce_and_expiry() {
        let a = InferenceConformanceActivationV1 { chain_id:"hone-testnet".into(), protocol_version:1,
            contract_root:[1;32], first_epoch:100, authority_policy_root:[2;32], nonce:4, expires_epoch:120 };
        let bytes = a.signing_bytes(80).unwrap();
        let mut changed=a.clone();changed.nonce+=1;
        assert_ne!(bytes, changed.signing_bytes(80).unwrap());
        let mut invalid=a;invalid.first_epoch=80;
        assert_eq!(invalid.signing_bytes(80), Err("activation must be future and unexpired"));
    }
}
