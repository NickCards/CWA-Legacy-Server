use crate::game_server::{ProcessPacketError, ProcessPacketErrorType};

pub fn zone_instance_guid(index: u32, template_guid: u8) -> u64 {
    ((index as u64) << 8) | (template_guid as u64)
}

pub fn zone_template_guid(instance_guid: u64) -> u8 {
    (instance_guid & 0xff) as u8
}

pub fn shorten_zone_index(instance_guid: u64) -> u32 {
    ((instance_guid >> 8) & 0xffffffff) as u32
}

pub const AMBIENT_NPC_DISCRIMINANT: u8 = 0x10;
pub const FIXTURE_DISCRIMINANT: u8 = 0x20;
pub const MOUNT_DISCRIMINANT: u8 = 0x30;
pub const SABER_DUEL_OPPONENT_DISCRIMINANT: u8 = 0x40;
pub const PET_DISCRIMINANT: u8 = 0x50;
pub const HOSTILE_NPC_DISCRIMINANT: u8 = 0x60;
pub const PROJECTILE_DISCRIMINANT: u8 = 0x70;
pub const DATABASE_AMBIENT_NPC_DISCRIMINANT: u8 = 0x80;

pub fn npc_guid(discriminant: u8, zone_guid: u64, index: u16) -> u64 {
    ((discriminant as u64) << 56) | ((index as u64) << 40) | zone_guid
}

pub fn player_guid(player_guid: u32) -> u64 {
    player_guid as u64
}

pub fn shorten_player_guid(player_guid: u64) -> Result<u32, ProcessPacketError> {
    if player_guid > u32::MAX as u64 {
        Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!("Player GUID {} must be <= {}", player_guid, u32::MAX),
        ))
    } else {
        Ok(player_guid as u32)
    }
}

pub fn mount_guid(rider: u64) -> u64 {
    ((MOUNT_DISCRIMINANT as u64) << 56) | rider
}

pub fn pet_guid(owner: u64) -> u64 {
    ((PET_DISCRIMINANT as u64) << 56) | owner
}

pub fn saber_duel_opponent_guid(player_guid: u32) -> u64 {
    ((SABER_DUEL_OPPONENT_DISCRIMINANT as u64) << 56) | (player_guid as u64)
}
