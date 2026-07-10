use num_enum::TryFromPrimitive;
use packet_serialize::{DeserializePacket, LengthlessVec, SerializePacket};

use super::{GamePacket, OpCode};

#[derive(Copy, Clone, Debug, PartialEq, Eq, TryFromPrimitive)]
#[repr(u16)]
pub enum PurchaseOpCode {
    EnableMarketplace = 0x06,

    StoreCategories = 0x0e,

    StoreItemGroups = 0x14,

    Billboards = 0x28,

    StoreCategoryGroups = 0x2a,

    EnableMarketplaceRequest = 0x06_00 + 0x06,

    StoreCategoriesRequest = 0x06_00 + 0x0f,

    UnknownRequest13 = 0x06_00 + 0x13,

    StoreCategoryGroupsRequest = 0x06_00 + 0x15,

    StoreItemGroupsRequest = 0x06_00 + 0x1d,
}

impl PurchaseOpCode {
    pub fn wire_value(self) -> u16 {
        let raw = self as u16;
        if raw & 0xff00 == 0x0600 {
            raw & 0x00ff
        } else {
            raw
        }
    }

    pub fn is_request(self) -> bool {
        (self as u16) & 0xff00 == 0x0600
    }

    pub fn from_request_wire(sub_op: u16) -> Result<Self, num_enum::TryFromPrimitiveError<Self>> {
        Self::try_from(0x0600 | sub_op)
    }
}

impl SerializePacket for PurchaseOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Purchase.serialize(buffer);
        self.wire_value().serialize(buffer);
    }
}

#[derive(SerializePacket, DeserializePacket)]
pub struct EnableMarketplace {
    pub enabled: bool,
}

impl GamePacket for EnableMarketplace {
    type Header = PurchaseOpCode;
    const HEADER: Self::Header = PurchaseOpCode::EnableMarketplace;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreCategory {
    pub guid: u32,
    pub unknown1: u32,
    pub unknown2: u32,
    pub unknown3: u32,
    pub unknown4: u32,
    pub unknown5: u32,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreCategories {
    pub categories: Vec<StoreCategory>,
}

impl GamePacket for StoreCategories {
    type Header = PurchaseOpCode;
    const HEADER: Self::Header = PurchaseOpCode::StoreCategories;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreItemGroupItem {
    pub guid: u32,
    pub unknown: u32,
    pub unknown2: u32,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreItemGroup {
    pub guid: u32,
    pub name_id: u32,
    pub image_set_id: u32,
    pub tint_id: u32,
    pub is_exclusive: bool,
    pub items: Vec<StoreItemGroupItem>,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreItemGroups {
    pub groups: Vec<StoreItemGroup>,
}

impl GamePacket for StoreItemGroups {
    type Header = PurchaseOpCode;
    const HEADER: Self::Header = PurchaseOpCode::StoreItemGroups;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct BillboardPanel {
    pub unknown1: u32,
    pub unknown2: u32,
    pub unknown3: u32,
    pub members_only: bool,
    pub unknown4: u32,
    pub unknown5: u32,
    pub unknown6: u32,
    pub unknown7: u32,
    pub swf_name: String,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct Billboard {
    pub unknown1: u32,
    pub unknown2: u32,
    pub panels: Vec<BillboardPanel>,
}

#[derive(SerializePacket)]
pub struct BillboardsData {
    pub billboards: LengthlessVec<Billboard>,
}

pub struct Billboards {
    pub data: BillboardsData,
}

impl SerializePacket for Billboards {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        let mut inner_buffer = Vec::new();
        self.data.serialize(&mut inner_buffer);
        (self.data.billboards.0.len() as u32).serialize(buffer);
        inner_buffer.serialize(buffer);
    }
}

impl GamePacket for Billboards {
    type Header = PurchaseOpCode;

    const HEADER: Self::Header = PurchaseOpCode::Billboards;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreCategoryGroup {
    pub guid: u32,
    pub unknown1: u32,
    pub unknown2: Vec<u32>,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct StoreCategoryGroups {
    pub groups: Vec<StoreCategoryGroup>,
}

impl GamePacket for StoreCategoryGroups {
    type Header = PurchaseOpCode;
    const HEADER: Self::Header = PurchaseOpCode::StoreCategoryGroups;
}

#[derive(DeserializePacket, Debug)]
pub struct LocaleRequest {
    pub locale: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_opcodes_keep_their_byte_value() {
        assert_eq!(PurchaseOpCode::EnableMarketplace.wire_value(), 0x06);
        assert_eq!(PurchaseOpCode::StoreCategories.wire_value(), 0x0e);
        assert_eq!(PurchaseOpCode::StoreItemGroups.wire_value(), 0x14);
        assert_eq!(PurchaseOpCode::Billboards.wire_value(), 0x28);
        assert_eq!(PurchaseOpCode::StoreCategoryGroups.wire_value(), 0x2a);
    }

    #[test]
    fn request_opcodes_unwrap_to_their_byte_value() {
        assert_eq!(PurchaseOpCode::EnableMarketplaceRequest.wire_value(), 0x06);
        assert_eq!(PurchaseOpCode::StoreCategoriesRequest.wire_value(), 0x0f);
        assert_eq!(PurchaseOpCode::UnknownRequest13.wire_value(), 0x13);
        assert_eq!(
            PurchaseOpCode::StoreCategoryGroupsRequest.wire_value(),
            0x15
        );
        assert_eq!(PurchaseOpCode::StoreItemGroupsRequest.wire_value(), 0x1d);
    }

    #[test]
    fn from_request_wire_round_trips() {
        for raw in [0x06_u16, 0x0f, 0x13, 0x15, 0x1d] {
            let parsed = PurchaseOpCode::from_request_wire(raw).expect("known sub-op");
            assert!(parsed.is_request(), "0x{:02x} should be a request", raw);
            assert_eq!(parsed.wire_value(), raw);
        }
    }

    #[test]
    fn responses_are_not_requests() {
        assert!(!PurchaseOpCode::EnableMarketplace.is_request());
        assert!(!PurchaseOpCode::StoreCategories.is_request());
        assert!(!PurchaseOpCode::StoreItemGroups.is_request());
        assert!(!PurchaseOpCode::Billboards.is_request());
        assert!(!PurchaseOpCode::StoreCategoryGroups.is_request());
    }

    #[test]
    fn enable_marketplace_serializes_to_expected_bytes() {
        let packet = EnableMarketplace { enabled: true };
        let bytes = <EnableMarketplace as GamePacket>::serialize(&packet);
        assert_eq!(bytes, vec![0x42, 0x00, 0x06, 0x00, 0x01]);
    }
}
