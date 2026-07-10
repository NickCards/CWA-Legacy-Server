use serde::Deserialize;

use crate::game_server::packets::item::EquipmentSlot;
use crate::game_server::packets::item::ItemDefinition;
use crate::game_server::packets::player_update::CustomizationSlot;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
struct ItemDto {
    guid: u32,
    name_id: u32,
    description_id: u32,
    icon_set_id: u32,
    tint: u32,
    unknown6: u32,
    unknown7: u32,
    cost: u32,
    item_class: i32,
    required_battle_class: u32,
    slot: Option<String>,
    disable_trade: bool,
    disable_sale: bool,
    model_name: String,
    texture_alias: String,
    required_gender: u32,
    item_type: u32,
    category: u32,
    members: bool,
    non_minigame: bool,
    weapon_trail_effect: u32,
    composite_effect: u32,
    power_rating: u32,
    min_battle_class_level: u32,
    rarity: u32,
    activatable_ability_id: u32,
    passive_ability_id: u32,
    single_use: bool,
    max_stack_size: i32,
    is_tintable: bool,
    tint_alias: String,
    disable_preview: bool,
    unknown33: bool,
    race_set_id: u32,
    unknown35: bool,
    unknown36: u32,
    unknown37: u32,
    customization_slot: Option<String>,
    customization_id: u32,
    unknown40: u32,
}

fn map_slot_from_database(slot_str: Option<String>) -> EquipmentSlot {
    match slot_str.as_deref() {
        Some("Head") => EquipmentSlot::Head,
        Some("Hands") => EquipmentSlot::Hands,
        Some("Body") => EquipmentSlot::Body,
        Some("Feet") => EquipmentSlot::Feet,
        Some("Shoulders") => EquipmentSlot::Shoulders,
        Some("FacePattern") => EquipmentSlot::FacePattern,
        Some("PrimaryWeapon") => EquipmentSlot::PrimaryWeapon,
        Some("SecondaryWeapon") => EquipmentSlot::SecondaryWeapon,
        Some("PrimarySaberShape") => EquipmentSlot::PrimarySaberShape,
        Some("PrimarySaberColor") => EquipmentSlot::PrimarySaberColor,
        Some("SecondarySaberShape") => EquipmentSlot::SecondarySaberShape,
        Some("SecondarySaberColor") => EquipmentSlot::SecondarySaberColor,
        Some("CustomHead") => EquipmentSlot::CustomHead,
        Some("CustomHair") => EquipmentSlot::CustomHair,
        Some("CustomModel") => EquipmentSlot::CustomModel,
        Some("CustomBeard") => EquipmentSlot::CustomBeard,
        _ => EquipmentSlot::None,
    }
}

fn map_customization_slot_from_database(
    customization_slot_str: Option<String>,
) -> CustomizationSlot {
    match customization_slot_str.as_deref() {
        Some("Head") => CustomizationSlot::HeadModel,
        Some("Hair") => CustomizationSlot::HairStyle,
        Some("Model") => CustomizationSlot::BodyModel,
        Some("Beard") => CustomizationSlot::FacialHair,
        Some("FacePattern") => CustomizationSlot::FacePattern,
        Some("SkinTone") => CustomizationSlot::SkinTone,
        Some("HairColor") => CustomizationSlot::HairColor,
        Some("EyeColor") => CustomizationSlot::EyeColor,
        _ => CustomizationSlot::None,
    }
}

fn dto_to_item(dto: ItemDto) -> ItemDefinition {
    ItemDefinition {
        comment: serde::de::IgnoredAny,
        guid: dto.guid,
        name_id: dto.name_id,
        description_id: dto.description_id,
        icon_set_id: dto.icon_set_id,
        tint: dto.tint,
        unknown6: dto.unknown6,
        unknown7: dto.unknown7,
        cost: dto.cost,
        item_class: dto.item_class,
        required_battle_class: dto.required_battle_class,
        slot: map_slot_from_database(dto.slot),
        disable_trade: dto.disable_trade,
        disable_sale: dto.disable_sale,
        model_name: dto.model_name,
        texture_alias: dto.texture_alias,
        required_gender: dto.required_gender,
        item_type: dto.item_type,
        category: dto.category,
        members: dto.members,
        non_minigame: dto.non_minigame,
        weapon_trail_effect: dto.weapon_trail_effect,
        composite_effect: dto.composite_effect,
        power_rating: dto.power_rating,
        min_battle_class_level: dto.min_battle_class_level,
        rarity: dto.rarity,
        activatable_ability_id: dto.activatable_ability_id,
        passive_ability_id: dto.passive_ability_id,
        single_use: dto.single_use,
        max_stack_size: dto.max_stack_size,
        is_tintable: dto.is_tintable,
        tint_alias: dto.tint_alias,
        disable_preview: dto.disable_preview,
        unknown33: dto.unknown33,
        race_set_id: dto.race_set_id,
        unknown35: dto.unknown35,
        unknown36: dto.unknown36,
        unknown37: dto.unknown37,
        customization_slot: map_customization_slot_from_database(dto.customization_slot),
        customization_id: dto.customization_id,
        unknown40: dto.unknown40,
        stats: Vec::new(),
        abilities: Vec::new(),
    }
}

pub struct ItemsRepository {
    api: ApiClient,
}

impl ItemsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<ItemDefinition>, PersistenceError> {
        let dtos: Vec<ItemDto> = self
            .api
            .get_opt("/v1/catalog/items")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().map(dto_to_item).collect())
    }

    pub async fn fetch_by_guid(
        &self,
        guid: u32,
    ) -> Result<Option<ItemDefinition>, PersistenceError> {
        let dto: Option<ItemDto> = self
            .api
            .get_opt(&format!("/v1/catalog/items/{}", guid))
            .await?;
        Ok(dto.map(dto_to_item))
    }
}
