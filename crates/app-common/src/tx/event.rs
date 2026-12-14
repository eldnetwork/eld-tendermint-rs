//! Indexed event attributes for delivered txs.
//!
//! The ABCI socket layer (`abci-rs`) owns the wire `EventAttribute` type. This crate
//! keeps a matching owned form so it does not depend on `abci-rs` (rustc/time pins).

/// Indexed key/value attribute attached to an ABCI `Event`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventAttribute {
    /// Attribute key bytes (usually UTF-8).
    pub key: Vec<u8>,
    /// Attribute value bytes (usually UTF-8).
    pub value: Vec<u8>,
    /// Whether indexers should index this attribute.
    pub index: bool,
}

/// Builds an indexed event attribute from UTF-8 key and value strings.
pub fn create_event_attribute(key: String, value: String) -> EventAttribute {
    EventAttribute {
        key: key.into_bytes(),
        value: value.into_bytes(),
        index: true,
    }
}
