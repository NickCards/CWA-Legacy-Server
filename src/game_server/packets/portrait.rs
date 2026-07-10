use num_enum::TryFromPrimitive;
use packet_serialize::{DeserializePacket, SerializePacket};

use super::OpCode;

#[derive(Copy, Clone, Debug, TryFromPrimitive)]
#[repr(u16)]
pub enum PortraitOpCode {
    ApplyCustomization = 0x01,

    SetPortrait = 0x03,
}

impl SerializePacket for PortraitOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Portrait.serialize(buffer);
        (*self as u16).serialize(buffer);
    }
}

#[derive(Debug, DeserializePacket)]
pub struct ApplyCustomizationPacket {
    pub customization_type: u8,

    pub customization_value: u32,

    pub unknown1: u32,
}

#[derive(Debug, DeserializePacket)]
pub struct SetPortraitPacket {
    pub player_guid: u32,

    pub unknown1: u32,

    pub portrait_type: String,
}

#[derive(SerializePacket)]
pub struct CustomizationAppliedResponse {
    pub success: bool,
    pub customization_type: u8,
    pub new_value: u32,
}
