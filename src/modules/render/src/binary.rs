//! Primitive binary codec for kind-owned cooked payloads.
//!
//! The `.rasset` shell is provided by `resonate-assets`; this module only
//! contains bounded little-endian primitives for shader and material payloads.

const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
const MAX_COLLECTION_ITEMS: usize = 1_000_000;

#[derive(Debug, Default)]
pub(crate) struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub(crate) fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn f32(&mut self, value: f32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    pub(crate) fn string(&mut self, value: &str) {
        self.u32(u32::try_from(value.len()).expect("string length fits in u32"));
        self.bytes(value.as_bytes());
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[derive(Debug)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    pub(crate) fn finish(self) -> Result<(), String> {
        if self.offset == self.data.len() {
            Ok(())
        } else {
            Err(format!(
                "{} trailing payload bytes",
                self.data.len() - self.offset
            ))
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| "payload offset overflow".to_string())?;
        if end > self.data.len() {
            return Err(format!(
                "payload truncated: need {len} bytes at offset {}, only {} remain",
                self.offset,
                self.data.len() - self.offset
            ));
        }
        let slice = &self.data[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(format!("invalid boolean byte {value}")),
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(
            bytes.try_into().expect("take(4) returns four bytes"),
        ))
    }

    pub(crate) fn i32(&mut self) -> Result<i32, String> {
        let bytes = self.take(4)?;
        Ok(i32::from_le_bytes(
            bytes.try_into().expect("take(4) returns four bytes"),
        ))
    }

    pub(crate) fn f32(&mut self) -> Result<f32, String> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes(
            bytes.try_into().expect("take(4) returns four bytes"),
        ))
    }

    pub(crate) fn bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        self.take(len)
    }

    pub(crate) fn count(&mut self) -> Result<usize, String> {
        let count = self.u32()? as usize;
        if count > MAX_COLLECTION_ITEMS {
            return Err(format!(
                "collection count {count} exceeds limit {MAX_COLLECTION_ITEMS}"
            ));
        }
        Ok(count)
    }

    pub(crate) fn string(&mut self) -> Result<String, String> {
        let length = self.u32()? as usize;
        if length > MAX_STRING_BYTES {
            return Err(format!(
                "string length {length} exceeds limit {MAX_STRING_BYTES}"
            ));
        }
        let bytes = self.bytes(length)?;
        String::from_utf8(bytes.to_vec()).map_err(|error| format!("invalid UTF-8 string: {error}"))
    }
}
