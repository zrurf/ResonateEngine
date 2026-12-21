use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use crate::{AssetError, ContentHash};

/// Stable 128-bit asset GUID (random identity, independent of path/name).
///
/// Stored as a numeric `u128`; canonical UUID text maps big-endian
/// (`00112233-...` -> `0x0011223344556677_8899aabbccddeeff`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetGuid(u128);

impl AssetGuid {
    pub const fn from_u128(value: u128) -> Self {
        Self(value)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }

    pub const fn hi(self) -> u64 {
        (self.0 >> 64) as u64
    }

    pub const fn lo(self) -> u64 {
        self.0 as u64
    }

    pub const fn from_parts(hi: u64, lo: u64) -> Self {
        Self(((hi as u128) << 64) | lo as u128)
    }

    pub const fn to_be_bytes(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    pub const fn from_be_bytes(bytes: [u8; 16]) -> Self {
        Self(u128::from_be_bytes(bytes))
    }

    pub fn parse(text: &str) -> Result<Self, AssetError> {
        let bytes = text.as_bytes();
        if bytes.len() != 36
            || bytes[8] != b'-'
            || bytes[13] != b'-'
            || bytes[18] != b'-'
            || bytes[23] != b'-'
        {
            return Err(AssetError::InvalidAssetGuid(text.to_string()));
        }
        let mut hex = [0u8; 32];
        let mut index = 0usize;
        for (cursor, byte) in bytes.iter().enumerate() {
            if matches!(cursor, 8 | 13 | 18 | 23) {
                continue;
            }
            hex[index] = *byte;
            index += 1;
        }
        let hex = std::str::from_utf8(&hex)
            .map_err(|_| AssetError::InvalidAssetGuid(text.to_string()))?;
        let value = u128::from_str_radix(hex, 16)
            .map_err(|_| AssetError::InvalidAssetGuid(text.to_string()))?;
        Ok(Self(value))
    }

    pub fn to_uuid_string(&self) -> String {
        self.to_string()
    }
}

impl fmt::Debug for AssetGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetGuid({self})")
    }
}

impl fmt::Display for AssetGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hi = self.hi();
        let lo = self.lo();
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            (hi >> 32) as u32,
            (hi >> 16) as u16,
            hi as u16,
            (lo >> 48) as u16,
            lo & 0x0000_ffff_ffff_ffff
        )
    }
}

impl From<u128> for AssetGuid {
    fn from(value: u128) -> Self {
        Self(value)
    }
}

impl From<AssetGuid> for u128 {
    fn from(guid: AssetGuid) -> Self {
        guid.0
    }
}

impl FromStr for AssetGuid {
    type Err = AssetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

/// Canonical asset URI: `res://<guid>?<sorted selectors>#<subresource>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AssetUri {
    guid: AssetGuid,
    selectors: BTreeMap<String, String>,
    subresource: Option<String>,
}

impl AssetUri {
    pub fn new(guid: AssetGuid) -> Self {
        Self {
            guid,
            selectors: BTreeMap::new(),
            subresource: None,
        }
    }

    pub fn with_selector(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.selectors.insert(key.into(), value.into());
        self
    }

    pub fn with_subresource(mut self, key: impl Into<String>) -> Self {
        self.subresource = Some(key.into());
        self
    }

    pub fn guid(&self) -> AssetGuid {
        self.guid
    }

    pub fn selectors(&self) -> &BTreeMap<String, String> {
        &self.selectors
    }

    pub fn selector(&self, key: &str) -> Option<&str> {
        self.selectors.get(key).map(String::as_str)
    }

    pub fn subresource(&self) -> Option<&str> {
        self.subresource.as_deref()
    }

    /// Stable hash of the canonical URI form for cache/registry keys.
    pub fn normalized_hash(&self) -> ContentHash {
        ContentHash::hash(self.to_string().as_bytes())
    }

    pub fn parse(text: &str) -> Result<Self, AssetError> {
        let invalid =
            |reason: &str| AssetError::InvalidAssetUri(text.to_string(), reason.to_string());
        let Some(rest) = text.strip_prefix("res://") else {
            return Err(invalid("expected res:// scheme"));
        };
        let (before_fragment, fragment) = match rest.split_once('#') {
            Some((before, fragment)) => {
                if fragment.contains('#') {
                    return Err(invalid("fragment contains '#'"));
                }
                (before, Some(fragment))
            }
            None => (rest, None),
        };
        let (guid_part, query_part) = match before_fragment.split_once('?') {
            Some((guid, query)) => (guid, Some(query)),
            None => (before_fragment, None),
        };
        if guid_part.is_empty() {
            return Err(invalid("asset GUID is empty"));
        }
        let guid = AssetGuid::parse(guid_part).map_err(|_| invalid("invalid asset GUID"))?;
        let mut selectors = BTreeMap::new();
        if let Some(query) = query_part {
            if query.is_empty() {
                return Err(invalid("empty selector query"));
            }
            for pair in query.split('&') {
                let Some((raw_key, raw_value)) = pair.split_once('=') else {
                    return Err(invalid("selector must be key=value"));
                };
                let key =
                    decode_component(raw_key).ok_or_else(|| invalid("invalid selector key"))?;
                let value =
                    decode_component(raw_value).ok_or_else(|| invalid("invalid selector value"))?;
                if key.is_empty() {
                    return Err(invalid("selector key is empty"));
                }
                if selectors.insert(key, value).is_some() {
                    return Err(invalid("duplicate selector key"));
                }
            }
        }
        let subresource = match fragment {
            Some(fragment) => {
                if fragment.is_empty() {
                    return Err(invalid("empty subresource fragment"));
                }
                let decoded =
                    decode_component(fragment).ok_or_else(|| invalid("invalid subresource"))?;
                if decoded.is_empty() {
                    return Err(invalid("empty subresource fragment"));
                }
                Some(decoded)
            }
            None => None,
        };
        Ok(Self {
            guid,
            selectors,
            subresource,
        })
    }
}

impl fmt::Display for AssetUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "res://{}", self.guid)?;
        if !self.selectors.is_empty() {
            f.write_str("?")?;
            for (index, (key, value)) in self.selectors.iter().enumerate() {
                if index > 0 {
                    f.write_str("&")?;
                }
                f.write_str(&encode_component(key))?;
                f.write_str("=")?;
                f.write_str(&encode_component(value))?;
            }
        }
        if let Some(subresource) = &self.subresource {
            f.write_str("#")?;
            f.write_str(&encode_component(subresource))?;
        }
        Ok(())
    }
}

impl FromStr for AssetUri {
    type Err = AssetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn encode_component(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for byte in text.bytes() {
        if is_unreserved(byte) {
            output.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn decode_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b'%' {
            if cursor + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[cursor + 1])?;
            let low = hex_value(bytes[cursor + 2])?;
            output.push((high << 4) | low);
            cursor += 3;
        } else {
            if byte <= 0x20 || byte == 0x7f {
                return None;
            }
            output.push(byte);
            cursor += 1;
        }
    }
    String::from_utf8(output).ok()
}
