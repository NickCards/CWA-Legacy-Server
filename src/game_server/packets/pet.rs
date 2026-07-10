use num_enum::TryFromPrimitive;
use packet_serialize::{DeserializePacket, SerializePacket};

use super::{player_data::Pet, GamePacket, OpCode};

#[derive(Copy, Clone, Debug, TryFromPrimitive)]
#[repr(u8)]
pub enum PetOpCode {
    PetStatus = 0x3,

    PetSummon = 0x4,
    PetList = 0x5,
    PetActive = 0x9,
    PetBuyRequest = 0x19,
}

impl SerializePacket for PetOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Pet.serialize(buffer);
        (*self as u8).serialize(buffer);
    }
}

#[derive(SerializePacket)]
pub struct PetList {
    pub pets: Vec<Pet>,
}

impl GamePacket for PetList {
    type Header = PetOpCode;
    const HEADER: Self::Header = PetOpCode::PetList;
}

#[derive(DeserializePacket)]
pub struct PetSummonRequest {
    pub pet_id: u32,
    pub summon_flag: u8,
}

#[derive(SerializePacket)]
pub struct PetActive {
    pub pet_id: u32,
    pub npc_guid: u64,
}

impl GamePacket for PetActive {
    type Header = PetOpCode;
    const HEADER: Self::Header = PetOpCode::PetActive;
}
