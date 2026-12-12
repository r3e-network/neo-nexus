//! Canonical EVM header encoding. Only extraData changes in the signed message.
use super::*;
use crate::signing::decode_request_hex;
use rlp::RlpStream;

// Widths in bytes. Zero denotes an integer, None denotes variable-length data.
const FIELDS: &[(&str, Option<usize>)] = &[
    ("parentHash", Some(32)),
    ("sha3Uncles", Some(32)),
    ("miner", Some(20)),
    ("stateRoot", Some(32)),
    ("transactionsRoot", Some(32)),
    ("receiptsRoot", Some(32)),
    ("logsBloom", Some(256)),
    ("difficulty", Some(0)),
    ("number", Some(0)),
    ("gasLimit", Some(0)),
    ("gasUsed", Some(0)),
    ("timestamp", Some(0)),
    ("extraData", None),
    ("mixHash", Some(32)),
    ("nonce", Some(8)),
    ("baseFeePerGas", Some(0)),
    ("withdrawalsRoot", Some(32)),
    ("blobGasUsed", Some(0)),
    ("excessBlobGas", Some(0)),
    ("parentBeaconBlockRoot", Some(32)),
    ("requestsHash", Some(32)),
    ("blockAccessListHash", Some(32)),
    ("slotNumber", Some(0)),
];

fn decode(value: &Value, width: Option<usize>) -> Result<Vec<u8>> {
    let raw = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .context("Missing hex field")?;
    ensure!(raw.bytes().all(|b| b.is_ascii_hexdigit()), "Invalid hex");
    match width {
        Some(0) => {
            if raw == "0" {
                return Ok(Vec::new());
            }
            ensure!(raw.len() <= 64 && !raw.starts_with('0'), "Invalid quantity");
            if raw.len() % 2 == 1 {
                return decode_request_hex(&format!("0{raw}"));
            }
        }
        Some(n) => ensure!(raw.len() == 2 * n, "Invalid field length"),
        None => ensure!(raw.len() <= 2048, "Invalid dBFT payload size"),
    }
    decode_request_hex(raw)
}

fn number(bytes: &[u8]) -> Result<u64> {
    ensure!(bytes.len() <= 8, "Oversized header integer");
    Ok(bytes.iter().fold(0, |n, b| (n << 8) | u64::from(*b)))
}

pub(super) struct Header {
    pub hash: String,
    pub parent: String,
    pub time: u64,
    pub primary: u64,
    pub difficulty: u64,
    fields: Vec<Vec<u8>>,
}

impl Header {
    pub fn read(rpc: &Rpc<'_>, height: u32) -> Result<Self> {
        let data = rpc(
            "eth_getBlockByNumber",
            json!([format!("0x{height:x}"), false]),
        )?;
        Self::parse(&data, height)
            .context(Issue::Header)
            .with_context(|| format!("Cannot pin Neo X header at block {height}"))
    }

    pub fn parse(data: &Value, height: u32) -> Result<Self> {
        let len = FIELDS
            .iter()
            .rposition(|(name, _)| !data[*name].is_null())
            .map_or(15, |i| (i + 1).max(15));
        let fields = FIELDS[..len]
            .iter()
            .map(|(name, width)| {
                decode(&data[*name], *width).with_context(|| format!("Invalid {name}"))
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            number(&fields[8])? == u64::from(height),
            "Unexpected block number"
        );
        let h = Self {
            hash: format!("0x{}", hex_encode(&decode(&data["hash"], Some(32))?)),
            parent: format!("0x{}", hex_encode(&fields[0])),
            time: number(&fields[11])?,
            primary: number(&fields[14])?,
            difficulty: number(&fields[7])?,
            fields,
        };
        ensure!(
            h.hash == format!("0x{}", hex_encode(&Keccak256::digest(h.rlp(h.extra())))),
            "Neo X header hash mismatch"
        );
        Ok(h)
    }

    pub fn mix(&self) -> &[u8] {
        &self.fields[13]
    }
    pub fn extra(&self) -> &[u8] {
        &self.fields[12]
    }
    pub fn rlp(&self, extra: &[u8]) -> Vec<u8> {
        let mut stream = RlpStream::new_list(self.fields.len());
        for (i, value) in self.fields.iter().enumerate() {
            let bytes = if i == 12 { extra } else { value.as_slice() };
            stream.append(&bytes);
        }
        stream.out().to_vec()
    }
}
