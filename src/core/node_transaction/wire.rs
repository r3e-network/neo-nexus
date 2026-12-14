//! Single-signer Neo N3 native calls. No caller-provided VM instructions.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    signing::decode_request_hex,
    wallet::crypto::{hash160, neo_address_payload, valid_compressed_public_key},
};

// Native contract script hashes in wire order, as passed to System.Contract.Call.
const NEO: [u8; 20] = [
    0xf5, 0x63, 0xea, 0x40, 0xbc, 0x28, 0x3d, 0x4d, 0x0e, 0x05, 0xc4, 0x8e, 0xa3, 0x05, 0xb3, 0xf2,
    0xa0, 0x73, 0x40, 0xef,
];
const GAS: [u8; 20] = [
    0xcf, 0x76, 0xe2, 0x8b, 0xd0, 0x06, 0x2c, 0x4a, 0x47, 0x8e, 0xe3, 0x55, 0x61, 0x01, 0x13, 0x19,
    0xf3, 0xcf, 0xa4, 0xd2,
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    pub sender: String,
    pub nonce: u32,
    pub valid_until_block: u32,
    pub system_fee: i64,
    pub network_fee: i64,
    pub action: Action,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Vote {
        candidate: String,
    },
    Unvote {},
    Transfer {
        asset: Asset,
        recipient: String,
        amount: i64,
    },
    RegisterCandidate {
        public_key: String,
    },
    UnregisterCandidate {
        public_key: String,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum Asset {
    Neo,
    Gas,
}

impl Asset {
    pub(crate) fn contract(self) -> String {
        let mut bytes = match self {
            Self::Neo => NEO,
            Self::Gas => GAS,
        };
        bytes.reverse();
        format!("0x{}", crate::signing::hex_encode(&bytes))
    }
}

pub(super) fn account(address: &str) -> Result<[u8; 20]> {
    ensure!(
        address == address.trim(),
        "unexpected whitespace in Neo N3 address"
    );
    let payload = neo_address_payload(address).context("invalid Neo N3 address or checksum")?;
    payload[1..]
        .try_into()
        .context("invalid Neo N3 account length")
}

impl Intent {
    pub(super) fn script(&self, sender: &[u8; 20]) -> Result<Vec<u8>> {
        let mut script = Vec::new();
        // VM arguments go on the stack in reverse order.
        match &self.action {
            Action::Vote { candidate } => {
                ensure!(
                    valid_compressed_public_key(candidate),
                    "vote candidate must be a compressed P-256 public key"
                );
                push_bytes(&mut script, &decode_request_hex(candidate)?)?;
                push_bytes(&mut script, sender)?;
                call(script, 2, b"vote", &NEO)
            }
            Action::Unvote {} => {
                script.push(0x0b); // PUSHNULL
                push_bytes(&mut script, sender)?;
                call(script, 2, b"vote", &NEO)
            }
            Action::Transfer {
                asset,
                recipient,
                amount,
            } => {
                ensure!(
                    *amount > 0,
                    "transfer amount must be positive in atomic units"
                );
                let to = account(recipient).context("invalid recipient")?;
                ensure!(&to != sender, "sender and recipient must be different");
                script.push(0x0b); // null callback data
                push_amount(&mut script, *amount);
                push_bytes(&mut script, &to)?;
                push_bytes(&mut script, sender)?;
                let contract = match asset {
                    Asset::Neo => &NEO,
                    Asset::Gas => &GAS,
                };
                call(script, 4, b"transfer", contract)
            }
            // Both candidate calls take exactly one argument: the candidate
            // key. The chain checks the witness of that key itself, so the
            // key has to belong to the signing account.
            Action::RegisterCandidate { public_key } => {
                push_own_candidate_key(&mut script, sender, public_key)?;
                call(script, 1, b"registerCandidate", &NEO)
            }
            Action::UnregisterCandidate { public_key } => {
                push_own_candidate_key(&mut script, sender, public_key)?;
                call(script, 1, b"unregisterCandidate", &NEO)
            }
        }
    }

    pub(super) fn unsigned(&self, sender: &[u8; 20], script: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            self.valid_until_block > 0,
            "valid_until_block must be positive"
        );
        ensure!(
            self.system_fee > 0
                && self.network_fee > 0
                && self.system_fee.checked_add(self.network_fee).is_some(),
            "fees must be positive and fit in a signed 64-bit total"
        );
        ensure!(
            script.len() < 0xfd,
            "native script too large for a short VarInt"
        );
        let mut tx = vec![0]; // version
        tx.extend(self.nonce.to_le_bytes());
        tx.extend(self.system_fee.to_le_bytes());
        tx.extend(self.network_fee.to_le_bytes());
        tx.extend(self.valid_until_block.to_le_bytes());
        tx.push(1);
        tx.extend(sender);
        tx.extend([1, 0, script.len() as u8]); // CalledByEntry, no attributes
        tx.extend(script);
        Ok(tx)
    }
}

/// Push a candidate key that the signing account owns.
///
/// Registering and unregistering a candidate is self-determined on chain: the
/// native contract checks the witness of the candidate key, not of an
/// arbitrary sender. A key whose single-signature account is not the sender
/// could never succeed, and on chains that accept the call without that check
/// it would spend the registration price on someone else's key. Refuse it here
/// rather than build a transaction that cannot do what it claims.
fn push_own_candidate_key(script: &mut Vec<u8>, sender: &[u8; 20], public_key: &str) -> Result<()> {
    ensure!(
        valid_compressed_public_key(public_key),
        "candidate public key must be a compressed P-256 public key"
    );
    let key = decode_request_hex(public_key)?;
    let mut verification = vec![0x0c, 33];
    verification.extend_from_slice(&key);
    verification.extend_from_slice(&[0x41, 0x56, 0xe7, 0xb3, 0x27]);
    ensure!(
        hash160(&verification) == *sender,
        "the candidate public key must belong to the signing account. Candidate registration is self-determined"
    );
    push_bytes(script, &key)
}

fn push_bytes(script: &mut Vec<u8>, data: &[u8]) -> Result<()> {
    script.extend([0x0c, u8::try_from(data.len())?]);
    script.extend(data);
    Ok(())
}

fn push_amount(script: &mut Vec<u8>, amount: i64) {
    let bytes = amount.to_le_bytes();
    let (opcode, size) = match amount {
        1..=15 => {
            script.push(0x10 + amount as u8);
            return;
        }
        16..=127 => (0, 1),
        128..=32767 => (1, 2),
        32768..=2147483647 => (2, 4),
        _ => (3, 8),
    };
    script.push(opcode);
    script.extend(&bytes[..size]);
}

fn call(mut script: Vec<u8>, arity: u8, method: &[u8], contract: &[u8; 20]) -> Result<Vec<u8>> {
    script.extend([0x10 + arity, 0xc0, 0x1f]); // PACK, CallFlags.All
    push_bytes(&mut script, method)?;
    push_bytes(&mut script, contract)?;
    script.extend([0x41, 0x62, 0x7d, 0x5b, 0x52, 0x39]); // System.Contract.Call, ASSERT
    Ok(script)
}
