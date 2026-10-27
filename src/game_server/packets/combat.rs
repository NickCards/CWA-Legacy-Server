

use num_enum::TryFromPrimitive;
use packet_serialize::{DeserializePacket, SerializePacket};

use super::{GamePacket, OpCode};

#[derive(Copy, Clone, Debug, TryFromPrimitive)]
#[repr(u16)]
pub enum CombatOpCode {
    AutoAttackTarget = 0x1,
    AutoAttackOff = 0x2,
    SingleAttackTarget = 0x3,
    AttackTargetDamage = 0x4,
    AttackerMissed = 0x5,
    TargetDodged = 0x6,
    ProcessedAttack = 0x7,
    EnableBossDisplay = 0x9,
}

impl SerializePacket for CombatOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::Combat.serialize(buffer);
        (*self as u16).serialize(buffer);
    }
}

#[derive(SerializePacket, DeserializePacket)]
pub struct AutoAttackTarget {
    pub target_guid: u64,
}

impl GamePacket for AutoAttackTarget {
    type Header = CombatOpCode;
    const HEADER: Self::Header = CombatOpCode::AutoAttackTarget;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct SingleAttackTarget {
    pub target_guid: u64,
}

impl GamePacket for SingleAttackTarget {
    type Header = CombatOpCode;
    const HEADER: Self::Header = CombatOpCode::SingleAttackTarget;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct AttackTargetDamage {
    pub attacker_guid: u64,
    pub target_guid: u64,
    pub damage: u32,
    pub critical: bool,
}

impl GamePacket for AttackTargetDamage {
    type Header = CombatOpCode;
    const HEADER: Self::Header = CombatOpCode::AttackTargetDamage;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct AttackerMissed {
    pub attacker_guid: u64,
    pub target_guid: u64,
}

impl GamePacket for AttackerMissed {
    type Header = CombatOpCode;
    const HEADER: Self::Header = CombatOpCode::AttackerMissed;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct ProcessedAttack {

    pub unknown1: u64,
    pub attacker_guid: u64,
    pub target_guid: u64,
    pub damage: u32,
    pub target_max_hp: u32,

    pub composite_effect_id: u32,
    pub unknown7: bool,

    pub suppress_hit_reaction: bool,
    pub unknown9: u32,

    pub target_hp_before: u32,
}

impl GamePacket for ProcessedAttack {
    type Header = CombatOpCode;
    const HEADER: Self::Header = CombatOpCode::ProcessedAttack;
}
