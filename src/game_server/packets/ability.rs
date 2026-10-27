

use std::io::Cursor;

use num_enum::TryFromPrimitive;
use packet_serialize::{DeserializePacket, DeserializePacketError, SerializePacket};

use super::Pos;

#[derive(Copy, Clone, Debug, TryFromPrimitive)]
#[repr(u16)]
pub enum AbilityOpCode {
    LaunchAndLand = 0x4,
    RequestStartCast = 0xa,
    RequestDefinition = 0xc,
    DetonateProjectile = 0xe,
    ToggleLocationTargeting = 0xf,
    ReceiveTargetedLocation = 0x10,
}

pub const ACTION_BAR_TYPE_WEAPON: u32 = 1;

#[derive(SerializePacket, DeserializePacket)]
pub struct GuidAbilityTarget {

    pub self_guid: u64,
    pub target_guid: u64,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct AoeAbilityTarget {
    pub pos: Pos,
    pub guid: u64,
}

#[derive(SerializePacket, DeserializePacket)]
pub struct WithSelfAbilityTarget {
    pub guid: u64,
    pub target_guid: u64,
}

pub enum AbilityTargetType {
    Guid(GuidAbilityTarget),
    Aoe(AoeAbilityTarget),
    WithSelf(WithSelfAbilityTarget),
}

impl AbilityTargetType {

    pub fn target_guid(&self) -> u64 {
        match self {
            AbilityTargetType::Guid(target) => target.target_guid,
            AbilityTargetType::Aoe(target) => target.guid,
            AbilityTargetType::WithSelf(target) => target.target_guid,
        }
    }
}

impl DeserializePacket for AbilityTargetType {
    fn deserialize(cursor: &mut Cursor<&[u8]>) -> Result<Self, DeserializePacketError> {
        let raw_target_type: u32 = DeserializePacket::deserialize(cursor)?;
        match raw_target_type {
            0 => Ok(AbilityTargetType::Guid(GuidAbilityTarget::deserialize(
                cursor,
            )?)),
            1 => Ok(AbilityTargetType::Aoe(AoeAbilityTarget::deserialize(
                cursor,
            )?)),
            2 => Ok(AbilityTargetType::WithSelf(
                WithSelfAbilityTarget::deserialize(cursor)?,
            )),
            _ => Err(DeserializePacketError::UnknownDiscriminator),
        }
    }
}

#[derive(DeserializePacket)]
pub struct RequestStartCast {
    pub action_bar_type: u32,
    pub slot_index: u32,
    pub target: AbilityTargetType,
}
