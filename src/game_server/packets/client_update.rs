use packet_serialize::{DeserializePacket, SerializePacket};

use super::{
    item::{Attachment, EquipmentSlot, Item, ItemDefinition},
    player_data::{BattleClass, Slot},
    GamePacket, OpCode, Pos,
};

#[derive(Copy, Clone, Debug)]
pub enum ClientUpdateOpCode {
    Health = 0x1,
    AddItems = 0x2,

    ItemUpdate = 0x3,
    ItemDelete = 0x4,
    EquipItem = 0x5,
    UnequipItem = 0x6,
    Position = 0xc,
    Power = 0xd,
    Stats = 0x7,
    UpdateCredits = 0x13,

    ActivateProfile = 0x15,

    UpdateProfileExperience = 0xe,

    AddProfileAbilitySetApl = 0xf,

    UpdateActionBarSlot = 0x19,
    ProfilesStatus = 0x1f,
    PreloadCharactersDone = 0x1a,
}

impl SerializePacket for ClientUpdateOpCode {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        OpCode::ClientUpdate.serialize(buffer);
        (*self as u16).serialize(buffer);
    }
}

#[derive(Clone, SerializePacket)]
pub struct UpdateActionBarSlot {
    pub action_bar_type: u32,
    pub slot_index: u32,
    pub slot: Slot,
}

impl GamePacket for UpdateActionBarSlot {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::UpdateActionBarSlot;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct Position {
    pub player_pos: Pos,
    pub rot: Pos,
    pub is_teleport: bool,
    pub unknown2: bool,
}

impl GamePacket for Position {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::Position;
}

#[derive(Clone, SerializePacket)]
pub struct ProfileStatusEntry {
    pub profile_id: u32,
    pub status: bool,
}

#[derive(SerializePacket)]
pub struct ProfilesStatus {
    pub entries: Vec<ProfileStatusEntry>,
}

impl GamePacket for ProfilesStatus {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::ProfilesStatus;
}

pub struct ActivateProfile {
    pub battle_class: BattleClass,

    pub attachments: Vec<Attachment>,
}

impl SerializePacket for ActivateProfile {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        let mut blob = Vec::new();
        self.battle_class.serialize(&mut blob);
        (blob.len() as u32).serialize(buffer);
        buffer.extend_from_slice(&blob);

        (self.attachments.len() as u32).serialize(buffer);
        for attachment in &self.attachments {
            attachment.serialize(buffer);
        }

        self.battle_class.guid.serialize(buffer);
        0u32.serialize(buffer);
        0u32.serialize(buffer);
    }
}

impl GamePacket for ActivateProfile {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::ActivateProfile;
}

pub struct UpdateProfileExperience {
    pub profile_id: u32,
    pub level: u32,
    pub xp_in_level: u32,
    pub total_xp: u32,
}

impl SerializePacket for UpdateProfileExperience {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        self.profile_id.serialize(buffer);
        self.level.serialize(buffer);
        self.xp_in_level.serialize(buffer);
        self.total_xp.serialize(buffer);
        0u32.serialize(buffer);
    }
}

impl GamePacket for UpdateProfileExperience {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::UpdateProfileExperience;
}

pub struct AddProfileAbilitySetApl {
    pub battle_class: BattleClass,
}

impl SerializePacket for AddProfileAbilitySetApl {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        0u16.serialize(buffer);
        0u16.serialize(buffer);
        let mut blob = Vec::new();
        self.battle_class.serialize(&mut blob);
        (blob.len() as u32).serialize(buffer);
        buffer.extend_from_slice(&blob);
    }
}

impl GamePacket for AddProfileAbilitySetApl {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::AddProfileAbilitySetApl;
}

#[derive(SerializePacket)]
pub struct AddItemsData {
    pub item: Item,
    pub definition: ItemDefinition,
}

pub struct AddItems {
    pub data: AddItemsData,
}

impl SerializePacket for AddItems {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        let mut inner_buffer = Vec::new();
        self.data.serialize(&mut inner_buffer);
        inner_buffer.serialize(buffer);
    }
}

impl GamePacket for AddItems {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::AddItems;
}

#[allow(dead_code)]
pub struct ItemUpdate {
    pub item: Item,
}

impl SerializePacket for ItemUpdate {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        let mut inner_buffer = Vec::new();
        self.item.serialize(&mut inner_buffer);
        inner_buffer.serialize(buffer);
    }
}

impl GamePacket for ItemUpdate {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::ItemUpdate;
}

#[derive(SerializePacket)]
pub struct ItemDelete {
    pub guid: u32,
}

impl GamePacket for ItemDelete {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::ItemDelete;
}

#[derive(SerializePacket)]
pub struct EquipItem {
    pub item_guid: u32,
    pub attachment: Attachment,
    pub battle_class: u32,
    pub item_class: i32,
    pub equip: bool,
}

impl GamePacket for EquipItem {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::EquipItem;
}

#[derive(SerializePacket)]
pub struct UnequipItem {
    pub slot: EquipmentSlot,
    pub battle_class: u32,
}

impl GamePacket for UnequipItem {
    type Header = ClientUpdateOpCode;
    const HEADER: Self::Header = ClientUpdateOpCode::UnequipItem;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct Health {
    pub current: u32,
    pub max: u32,
}

impl GamePacket for Health {
    type Header = ClientUpdateOpCode;
    const HEADER: ClientUpdateOpCode = ClientUpdateOpCode::Health;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct Power {
    pub current: u32,
    pub max: u32,
}

impl GamePacket for Power {
    type Header = ClientUpdateOpCode;
    const HEADER: ClientUpdateOpCode = ClientUpdateOpCode::Power;
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug)]
pub enum StatId {
    MaxHealth = 1,
    Speed = 2,
    Range = 3,
    HealthRegen = 4,
    MaxPower = 5,
    PowerRegen = 6,
    MeleeDefense = 7,
    MeleeDodge = 8,
    MeleeCritRate = 9,
    MeleeCritMultiplier = 10,
    MeleeAccuracy = 11,
    WeaponDamageMultiplier = 12,
    HandToHandDamage = 13,
    WeaponDamage = 14,
    WeaponSpeed = 15,
    DamageReductionFlat = 16,
    ExperienceBoost = 17,
    DamageReductionPct = 18,
    DamageAddition = 19,
    DamageMultiplier = 20,
    HealingAddition = 21,
    HealingMultiplier = 22,
    AbilityCritRate = 33,
    AbilityCritMultiplier = 34,
    Luck = 35,
    HeadInflation = 36,
    CurrencyBoost = 37,
    Toughness = 50,
    AbilityCritVulnerability = 51,
    MeleeCritVulnerability = 52,
    RangeMultiplier = 53,
    MaxShield = 54,
    ShieldRegen = 55,
    MimicMovementSpeed = 57,
    GravityMultiplier = 58,
    JumpHeightMultiplier = 59,
}

impl SerializePacket for StatId {
    fn serialize(&self, buffer: &mut Vec<u8>) {
        (*self as u32).serialize(buffer);
    }
}

#[derive(SerializePacket)]
pub struct Stat {
    pub id: StatId,
    pub multiplier: u32,
    pub value1: f32,
    pub value2: f32,
}

#[derive(SerializePacket)]
pub struct Stats {
    pub stats: Vec<Stat>,
}

impl GamePacket for Stats {
    type Header = ClientUpdateOpCode;
    const HEADER: ClientUpdateOpCode = ClientUpdateOpCode::Stats;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct UpdateCredits {
    pub new_credits: u32,
}

impl GamePacket for UpdateCredits {
    type Header = ClientUpdateOpCode;

    const HEADER: Self::Header = ClientUpdateOpCode::UpdateCredits;
}

#[derive(SerializePacket, DeserializePacket)]
pub struct PreloadCharactersDone {
    pub unknown1: bool,
}

impl GamePacket for PreloadCharactersDone {
    type Header = ClientUpdateOpCode;
    const HEADER: ClientUpdateOpCode = ClientUpdateOpCode::PreloadCharactersDone;
}
